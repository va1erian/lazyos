//! Descriptors that read and write the persistent volume in place
//! ([`task::Fd::Vfs`]): `open`, `read`, `write`, `lseek`, `fstat` and the
//! positional variants.
//!
//! Every byte goes to the VFS at the descriptor's offset. There is no
//! snapshot, so a file is not bounded by the kernel heap, a second opener sees
//! the first one's writes, and the data is on the disk's side of `fsync`.
//! Permission was decided when the file was opened ([`OpenFile`]); the
//! handlers here only enforce the access mode the `open` asked for.

use alloc::vec::Vec;

use crate::fs::openfile::OpenFile;
use crate::fs::vfs::{self, Id, Meta};
use crate::task::{self, Fd};
use crate::user_ptr;

use super::errno::{err, fs_err, EBADF, EFAULT, EFBIG, EINVAL, ENOMEM};

/// Most bytes one `read` stages in kernel memory. A short read is legal, so a
/// larger request is served in pieces; this keeps the heap use per call
/// bounded. 1 MiB lets a large sequential read reach the filesystem as runs
/// long enough to skip the block cache (`ext2fs` `cache/range.rs`).
const READ_CHUNK: usize = 1 << 20;

/// Most bytes one piece of a `write` stages and hands to the filesystem.
const WRITE_MAX: usize = 1 << 20;

/// `lseek` whence values.
const SEEK_SET: u64 = 0;
const SEEK_CUR: u64 = 1;
const SEEK_END: u64 = 2;

/// Open the regular file at `path` as a VFS-backed descriptor for `id`.
///
/// Nothing reads the file here, so the read permission a snapshot open gets
/// from loading it is checked by the open itself, as is write, under the
/// names lock, so no rename swaps the file after the check
/// ([`OpenFile::open_as`]). The file this very open created (`created`) is
/// the caller's whatever its mode (`O_CREAT` with 0o200 and
/// `O_RDWR` must succeed); any other file at the name by then is checked.
pub(super) fn open_vfs_fd(
    id: Id,
    created: Option<vfs::Created>,
    path: &str,
    readable: bool,
    writable: bool,
    append: bool,
) -> u64 {
    let wanted = [(readable, vfs::READ), (writable, vfs::WRITE)];
    let mask = wanted.iter().filter(|(on, _)| *on);
    let mask = mask.fold(0, |mask, (_, bit)| mask | bit);
    match OpenFile::open_as(id, mask, created, path, readable, writable, append) {
        Ok(file) => super::fd::fd_result(task::fd_open(Fd::Vfs { file })),
        Err(error) => fs_err(error),
    }
}

/// Run `op` on the open file behind `fd`; `-EBADF` if `fd` is not a
/// VFS-backed descriptor. The description is cloned out of the table first, so
/// no table lock is held while the filesystem works.
pub(super) fn with_file(fd: u64, op: impl FnOnce(&OpenFile) -> u64) -> u64 {
    match task::fd_clone(fd as usize) {
        Some(Fd::Vfs { ref file }) => op(file),
        _ => err(EBADF),
    }
}

/// Current metadata of the open file behind `fd` (`fstat`, `statx`); `-EBADF`
/// if `fd` is not a VFS-backed descriptor.
pub(super) fn meta_of(fd: u64) -> Result<Meta, u64> {
    match task::fd_clone(fd as usize) {
        Some(Fd::Vfs { ref file }) => file.stat().map_err(fs_err),
        _ => Err(err(EBADF)),
    }
}

/// `read(2)`: from the descriptor offset, which then advances.
pub(super) fn read(file: &OpenFile, ptr: u64, len: u64) -> u64 {
    match read_at(file, file.offset(), ptr, len) {
        Ok(count) => {
            file.set_offset(file.offset() + count as u64);
            count as u64
        }
        Err(code) => code,
    }
}

/// `pread64(2)`: from `offset`, leaving the descriptor offset alone.
pub(super) fn pread(file: &OpenFile, ptr: u64, len: u64, offset: u64) -> u64 {
    match read_at(file, offset, ptr, len) {
        Ok(count) => count as u64,
        Err(code) => code,
    }
}

/// Stage up to [`READ_CHUNK`] bytes from `offset` and copy them out. The bytes
/// go through a kernel buffer so a bad user buffer is `-EFAULT` with nothing
/// lost, and the offset only moves once the copy succeeded.
fn read_at(file: &OpenFile, offset: u64, ptr: u64, len: u64) -> Result<usize, u64> {
    if !file.readable() {
        return Err(err(EBADF));
    }
    let want = (len as usize).min(READ_CHUNK);
    if want == 0 {
        return Ok(0);
    }
    let mut buf = Vec::new();
    if buf.try_reserve_exact(want).is_err() {
        return Err(err(ENOMEM));
    }
    // Zeroed in pieces: the first touch of fresh heap pages is what costs
    // (several milliseconds for a megabyte the heap just grew by).
    while buf.len() < want {
        let step = (want - buf.len()).min(COPY_PIECE);
        buf.resize(buf.len() + step, 0);
        breathe();
    }
    let count = file.read_at(offset, &mut buf).map_err(fs_err)?;
    // Out in pieces, interrupts let in between: each piece is checked against
    // the address space as it is copied, so a range unmapped meanwhile is
    // `-EFAULT`, never a write to memory the task no longer owns.
    let mut done = 0;
    for piece in buf[..count].chunks(COPY_PIECE) {
        user_ptr::field(ptr, done as u64)
            .and_then(|at| user_ptr::try_copy_to(at, piece))
            .map_err(|_| err(EFAULT))?;
        done += piece.len();
        breathe();
    }
    Ok(count)
}

/// Bytes of a staging buffer zeroed, or copied to or from user memory,
/// between two breaths. The first touch of fresh heap pages is what costs:
/// about 17 us a page under WHPX, so 64 KiB stays near 0.3 ms.
const COPY_PIECE: usize = 64 * 1024;

/// Let pending interrupts in between two pieces of a long call: these
/// handlers hold no lock (`block::iowait::breathe`).
fn breathe() {
    crate::block::iowait::breathe(crate::block::Wait::MaySleep);
}

/// `write(2)`: at the descriptor offset (or EOF for `O_APPEND`); the offset
/// ends up just past the bytes written.
pub(super) fn write(file: &OpenFile, ptr: u64, len: u64) -> u64 {
    match write_at(file, file.write_position(), ptr, len) {
        Ok((at, count)) => {
            file.set_offset(at + count as u64);
            count as u64
        }
        Err(code) => code,
    }
}

/// `pwrite64(2)`: at `offset` (Linux appends instead on an `O_APPEND` file),
/// leaving the descriptor offset alone.
pub(super) fn pwrite(file: &OpenFile, ptr: u64, len: u64, offset: u64) -> u64 {
    let at = if file.append() {
        file.write_position()
    } else {
        Ok(offset)
    };
    match write_at(file, at, ptr, len) {
        Ok((_, count)) => count as u64,
        Err(code) => code,
    }
}

/// Most bytes one `write` call takes, as Linux's `MAX_RW_COUNT`: a longer request is a short write.
const MAX_RW_COUNT: u64 = 0x7fff_f000;

/// Write `len` user bytes at `at`; returns where they landed and how many. A regular file takes
/// the whole request (up to [`MAX_RW_COUNT`]) as on Linux, in [`WRITE_MAX`] pieces: programs
/// such as WebKit's rule list store write a whole file with one `write` and take a short count
/// for success, so a clamp here would silently truncate it. Short only on an error or a full
/// disk, with the bytes that landed.
fn write_at(
    file: &OpenFile,
    at: Result<u64, crate::fs::vfs::FsError>,
    ptr: u64,
    len: u64,
) -> Result<(u64, usize), u64> {
    if !file.writable() {
        return Err(err(EBADF));
    }
    let at = at.map_err(fs_err)?;
    let total = len.min(MAX_RW_COUNT) as usize;
    let mut done = 0usize;
    while done < total {
        let want = (total - done).min(WRITE_MAX);
        // An offset that would wrap is `EFBIG`, as a write past the largest file.
        let landed = at
            .checked_add(done as u64)
            .ok_or_else(|| err(EFBIG))
            .and_then(|offset| {
                let bytes = user_ptr::field(ptr, done as u64)
                    .map_err(|_| err(EFAULT))
                    .and_then(|src| stage(src, want))?;
                file.write_at(offset, &bytes)
                    .map(|count| (count, bytes.len()))
                    .map_err(fs_err)
            });
        match landed {
            Ok((count, asked)) => {
                done += count;
                if count < asked {
                    break;
                }
            }
            // What landed before the error is the answer; the error comes with the next call.
            Err(code) if done == 0 => return Err(code),
            Err(_) => break,
        }
    }
    Ok((at, done))
}

/// Copy `len` user bytes into kernel memory. A filesystem write may sleep
/// (`block::iowait`), and while it does the task's other threads may unmap
/// the buffer: the bytes must not be read from user memory past that point.
/// The copy is made in pieces with interrupts let in between, each piece
/// checked against the address space as it is read.
pub(super) fn stage(ptr: u64, len: usize) -> Result<Vec<u8>, u64> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| err(ENOMEM))?;
    while bytes.len() < len {
        let from = bytes.len();
        let take = (len - from).min(COPY_PIECE);
        bytes.resize(from + take, 0);
        user_ptr::field(ptr, from as u64)
            .and_then(|at| user_ptr::try_copy_from(at, &mut bytes[from..]))
            .map_err(|_| err(EFAULT))?;
        breathe();
    }
    Ok(bytes)
}

/// `lseek(2)`. `SEEK_END` asks the filesystem for the current size, so it sees
/// other descriptors' writes. A position past the end is legal (a later write
/// leaves a hole); a negative one is `-EINVAL`.
pub(super) fn seek(file: &OpenFile, offset: i64, whence: u64) -> u64 {
    let base = match whence {
        SEEK_SET => 0,
        SEEK_CUR => file.offset(),
        SEEK_END => match file.stat() {
            Ok(meta) => meta.size,
            Err(error) => return fs_err(error),
        },
        _ => return err(EINVAL),
    };
    let target = i64::try_from(base)
        .ok()
        .and_then(|base| base.checked_add(offset))
        .filter(|target| *target >= 0);
    match target {
        Some(target) => {
            file.set_offset(target as u64);
            target as u64
        }
        None => err(EINVAL),
    }
}
