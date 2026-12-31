//! `fd_readdir`: a directory descriptor is a snapshot of the Linux
//! personality's `linux_dirent64` stream (`super::super::dirstream`), so a
//! WASI cookie is a byte offset in that stream, a record boundary as each
//! record's `next` reports it.

use alloc::vec::Vec;

use super::user::{put, put_u32};
use super::Ret;
use crate::process::linux::cwd;
use crate::task;
use wasiabi::layout::{dirent, DIRENT_BYTES as DIRENT};
use wasiabi::{errno, filetype};

/// Most stream bytes one look takes: a buffer larger than this (far past
/// what a libc asks for; `readdir` uses 32 KiB at most) takes several,
/// each written out before the next, so the kernel holds one window's
/// entries at a time whatever `len` the program gives. The suite's kernel
/// looks a page at a time, so its listings take several looks.
pub(crate) const WINDOW_MAX: usize = if cfg!(lazyos_tests) { 4096 } else { 1 << 20 };

/// The most entry bytes one look held, for the suite to check the kernel
/// never holds a whole listing (`wasm_wasi_readdir_many_windows`).
#[cfg(lazyos_tests)]
static HELD_MAX: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// The most entry bytes one look held since the last call, and reset.
#[cfg(lazyos_tests)]
pub(crate) fn held_max_for_test() -> usize {
    HELD_MAX.swap(0, core::sync::atomic::Ordering::Relaxed)
}
/// A `linux_dirent64` record: the header's length, where the name starts,
/// the shortest record and the alignment.
const NAME_AT: usize = 19;
const MIN_RECORD: usize = 24;

/// The WASI file type of a `d_type`.
fn kind(d_type: u8) -> u8 {
    match d_type {
        4 => filetype::DIRECTORY,
        8 => filetype::REGULAR_FILE,
        10 => filetype::SYMBOLIC_LINK,
        2 => filetype::CHARACTER_DEVICE,
        12 => filetype::SOCKET_STREAM,
        _ => filetype::UNKNOWN,
    }
}

/// One record at the start of `rest`: `(length, inode, d_type, name)`,
/// or `None` past the last whole, well-formed record.
fn record(rest: &[u8]) -> Option<(usize, u64, u8, &[u8])> {
    let head = rest.get(..NAME_AT)?;
    let len = usize::from(u16::from_le_bytes([head[16], head[17]]));
    if len < MIN_RECORD || len % 8 != 0 || len > rest.len() {
        return None;
    }
    let mut ino = [0u8; 8];
    ino.copy_from_slice(&head[..8]);
    let name = &rest[NAME_AT..len];
    let name = &name[..name.iter().position(|byte| *byte == 0)?];
    Some((len, u64::from_le_bytes(ino), head[18], name))
}

/// Append to `out` the WASI entries of the stream `window`, which starts
/// at `cookie`, until `out` holds `len` bytes; the stream bytes used.
fn entries(out: &mut Vec<u8>, window: &[u8], cookie: u64, len: usize) -> usize {
    let mut at = 0;
    while out.len() < len {
        let Some((size, ino, d_type, name)) = record(&window[at..]) else {
            break;
        };
        at += size;
        let next = cookie.saturating_add(at as u64);
        out.extend_from_slice(&dirent(next, ino, name.len() as u32, kind(d_type)));
        out.extend_from_slice(name);
    }
    at
}

/// `fd_readdir(fd, buf, len, cookie, bufused)`. The buffer is filled
/// whole while entries remain, a cut last entry included (that tells the
/// libc to ask again with a larger buffer, as the call's contract says);
/// a short `bufused` means the end of the directory.
pub(super) fn readdir(fd: u64, buf: u64, len: u64, cookie: u64, out: u64) -> Ret {
    cwd::dir_path_of_fd(fd).map_err(super::lerr)?;
    let len = usize::try_from(len).map_err(|_| errno::INVAL)?;
    let mut written = 0;
    let mut at = cookie;
    while written < len {
        let missing = len - written;
        // A WASI entry is at most a few bytes longer than its record (24
        // header bytes against 19 and padding), so twice what is missing
        // and a record more is always enough stream.
        let want = missing
            .saturating_mul(2)
            .saturating_add(DIRENT + 280)
            .min(WINDOW_MAX);
        let window = task::fd_peek_at(fd as usize, at, want).ok_or(errno::BADF)?;
        // This window's entries only (a few bytes more than the window):
        // out to the program before the next look.
        let mut bytes = Vec::new();
        let used = entries(&mut bytes, &window, at, missing);
        #[cfg(lazyos_tests)]
        HELD_MAX.fetch_max(bytes.len(), core::sync::atomic::Ordering::Relaxed);
        if used == 0 {
            break;
        }
        let take = bytes.len().min(missing);
        let to = buf.checked_add(written as u64).ok_or(errno::FAULT)?;
        put(to, &bytes[..take])?;
        written += take;
        at = at.saturating_add(used as u64);
        crate::latency::window::poll_point();
    }
    put_u32(out, written as u32)
}
