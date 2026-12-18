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

/// Most stream bytes one call looks at: a buffer this large is already
/// far past what a libc asks for (`readdir` uses 32 KiB at most).
const WINDOW_MAX: usize = 1 << 20;
/// A `linux_dirent64` record: the header's length, where the name starts,
/// the shortest record and the alignment.
const NAME_AT: usize = 19;
const MIN_RECORD: usize = 24;

/// The WASI file type of a `d_type`.
fn kind(d_type: u8) -> u8 {
    match d_type {
        4 => filetype::DIRECTORY,
        8 => filetype::REGULAR_FILE,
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

/// The WASI entries of the stream `window`, which starts at `cookie`,
/// cut at `len` bytes (a cut entry tells the libc to ask again with a
/// larger buffer, as the call's contract says).
fn entries(window: &[u8], cookie: u64, len: usize) -> Vec<u8> {
    let mut out = Vec::new();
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
    out.truncate(len);
    out
}

/// `fd_readdir(fd, buf, len, cookie, bufused)`.
pub(super) fn readdir(fd: u64, buf: u64, len: u64, cookie: u64, out: u64) -> Ret {
    cwd::dir_path_of_fd(fd).map_err(super::lerr)?;
    let len = usize::try_from(len).map_err(|_| errno::INVAL)?;
    // A record grows by at most its header when it is re-laid out, so
    // twice the buffer and a record more is always enough stream.
    let want = len
        .saturating_mul(2)
        .saturating_add(DIRENT + 280)
        .min(WINDOW_MAX);
    let window = task::fd_peek_at(fd as usize, cookie, want).ok_or(errno::BADF)?;
    let bytes = entries(&window, cookie, len);
    put(buf, &bytes)?;
    put_u32(out, bytes.len() as u32)
}
