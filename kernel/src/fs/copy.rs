//! Copying a range of one file to another inside the kernel: behind
//! `copy_file_range` and `sendfile` (`process::linux::filecopy`, `sendfile`)
//! and `CopyRange` of `os.lazy.vfs.v1`. Who may do it was decided when the
//! files were opened; what is said here is only what a range may be.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::openfile::OpenFile;
use super::vfs::FsError;
use crate::latency::window::poll_point;
use crate::mem::memfd::{Memfd, MemfdError};
use crate::task;

/// Most bytes held in kernel memory between a read and its write.
pub const PIECE: usize = 256 * 1024;
/// As much of that is cleared between two looks at the interrupts.
const CLEAR: usize = 64 * 1024;

/// Most bytes one call copies, as Linux's `MAX_RW_COUNT`.
pub const MOST: u64 = 0x7fff_f000;

/// What a range is read from or written to.
pub enum End {
    /// An open file of a filesystem.
    File(Arc<OpenFile>),
    /// A `memfd`.
    Memory(Arc<Memfd>),
}

/// Why nothing was copied.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CopyError {
    Fs(FsError),
    Memory(MemfdError),
    /// The range starts at the largest offset there is, or past it.
    TooLarge,
    /// The range ends past the largest number.
    Overflow,
    /// No kernel memory for the piece in between.
    NoMemory,
}

impl End {
    pub fn readable(&self) -> bool {
        match self {
            End::File(file) => file.readable(),
            End::Memory(_) => true,
        }
    }

    pub fn writable(&self) -> bool {
        match self {
            End::File(file) => file.writable(),
            End::Memory(_) => true,
        }
    }

    /// Whether every write goes to the end (`O_APPEND`).
    pub fn append(&self) -> bool {
        matches!(self, End::File(file) if file.append())
    }

    pub fn offset(&self) -> u64 {
        match self {
            End::File(file) => file.offset(),
            End::Memory(mem) => mem.offset(),
        }
    }

    pub fn set_offset(&self, offset: u64) {
        match self {
            End::File(file) => file.set_offset(offset),
            End::Memory(mem) => mem.set_offset(offset),
        }
    }

    pub fn size(&self) -> Result<u64, CopyError> {
        match self {
            End::File(file) => file.stat().map(|meta| meta.size).map_err(CopyError::Fs),
            End::Memory(mem) => Ok(mem.size()),
        }
    }

    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, CopyError> {
        match self {
            End::File(file) => file.read_at(offset, buf).map_err(CopyError::Fs),
            End::Memory(mem) => Ok(mem.read_at(offset, buf)),
        }
    }

    pub fn write_at(&self, offset: u64, data: &[u8]) -> Result<usize, CopyError> {
        match self {
            End::File(file) => file.write_at(offset, data).map_err(CopyError::Fs),
            End::Memory(mem) => mem.write_at(offset, data).map_err(CopyError::Memory),
        }
    }

    fn may_be(&self, other: &End) -> bool {
        match (self, other) {
            (End::File(one), End::File(other)) => one.may_be(other),
            (End::Memory(one), End::Memory(other)) => Arc::ptr_eq(one, other),
            _ => false,
        }
    }
}

/// Copy up to `len` bytes at `from_at` of `from` to `to_at` of `to`; how many
/// were. Fewer at the end of `from`, when something failed after some were
/// copied, and for a task that serves a disk. A range of a file onto a part of itself is refused.
pub fn range(from: &End, from_at: u64, to: &End, to_at: u64, len: u64) -> Result<u64, CopyError> {
    const LARGEST: u64 = i64::MAX as u64;
    if from_at.checked_add(len).is_none() || to_at.checked_add(len).is_none() {
        return Err(CopyError::Overflow);
    }
    let len = len.min(MOST).min(from.size()?.saturating_sub(from_at));
    if len == 0 {
        return Ok(0);
    }
    if to_at >= LARGEST {
        return Err(CopyError::TooLarge);
    }
    let len = len.min(LARGEST - to_at);
    if from.may_be(to) && from_at < to_at + len && to_at < from_at + len {
        return Err(CopyError::Fs(FsError::Invalid));
    }
    transfer(
        len,
        PIECE,
        CopyError::NoMemory,
        |done, piece| from.read_at(from_at + done, piece),
        |done, piece| to.write_at(to_at + done, piece),
    )
}

/// Move up to `len` bytes from `read` to `write`, both told how many went
/// before, `piece` bytes at a time; how many went. It ends early when `read`
/// gives less than it was asked for, when `write` does not take all of that,
/// when the task may not go on ([`go_on`]), and at an error, which is the
/// answer only if nothing went.
pub fn transfer<E>(
    len: u64,
    piece: usize,
    no_memory: E,
    mut read: impl FnMut(u64, &mut [u8]) -> Result<usize, E>,
    mut write: impl FnMut(u64, &[u8]) -> Result<usize, E>,
) -> Result<u64, E> {
    let room = usize::try_from(len).unwrap_or(piece).min(piece);
    let mut buf = cleared(room).ok_or(no_memory)?;
    let mut done = 0;
    while done < len {
        let want = usize::try_from(len - done).unwrap_or(room).min(room);
        let went = read(done, &mut buf[..want]).and_then(|got| {
            poll_point();
            write(done, &buf[..got.min(want)])
        });
        match went {
            Ok(count) => {
                done += count as u64;
                if count < want {
                    break;
                }
            }
            Err(error) if done == 0 => return Err(error),
            Err(_) => break,
        }
        if done < len && !go_on() {
            break;
        }
    }
    Ok(done)
}

/// `len` bytes of kernel memory.
fn cleared(len: usize) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(len).ok()?;
    while buf.len() < len {
        poll_point();
        buf.resize((buf.len() + CLEAR).min(len), 0);
    }
    Some(buf)
}

/// Between two pieces: let interrupts in and the other tasks have a turn.
/// `false` when the task is being ended, and when it serves a disk: whoever has
/// a turn may begin to wait for that disk with a filesystem held
/// (`fsops::provider_would_wait`), so such a task copies one piece a call.
fn go_on() -> bool {
    poll_point();
    if task::signal::fatal_pending() || crate::block::provider::serves_disk(task::current()) {
        return false;
    }
    if task::scheduling() && task::relax::can_block() {
        task::switch::yield_now();
    }
    true
}
