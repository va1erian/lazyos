//! `fd_read`, `fd_write`, `fd_pread`, `fd_pwrite`: the Linux personality's
//! `read`/`write`/`pread64`/`pwrite64` per iovec (a WASI iovec is two
//! 32-bit words, so the Linux vector calls cannot take the program's
//! array as it is).

use super::user::{iovecs, put_u32};
use super::{linux, Ret};
use crate::process::linux::{filerw, io};

/// Move the bytes of each iovec at `iovs` with `one(buffer, length,
/// done)`, stopping at the first short transfer, and write the total at
/// `out`. An error after some bytes moved is the short count, as a vector
/// call reports it.
fn each(iovs: u64, count: u64, out: u64, mut one: impl FnMut(u64, u64, u64) -> u64) -> Ret {
    let mut done = 0u64;
    for (buf, len) in iovecs(iovs, count)? {
        // The total is a u32: never move more than it can count (as Linux
        // clamps a vector to `SSIZE_MAX`), so a count the program reads
        // is the bytes that moved.
        let len = len.min(u64::from(u32::MAX).saturating_sub(done));
        if len == 0 {
            continue;
        }
        match linux(one(buf, len, done)) {
            Ok(moved) => {
                done += moved;
                if moved < len {
                    break;
                }
            }
            Err(code) if done == 0 => return Err(code),
            Err(_) => break,
        }
    }
    let done = u32::try_from(done).unwrap_or(u32::MAX);
    put_u32(out, done)
}

/// `fd_read(fd, iovs, count, nread)`.
pub(super) fn read(fd: u64, iovs: u64, count: u64, out: u64) -> Ret {
    each(iovs, count, out, |buf, len, _| io::sys_read(fd, buf, len))
}

/// `fd_write(fd, iovs, count, nwritten)`. To a pipe a short vector goes in
/// whole, as Linux's `writev` does.
pub(super) fn write(fd: u64, iovs: u64, count: u64, out: u64) -> Ret {
    let parts = iovecs(iovs, count)?;
    if parts.len() > 1 && io::is_atomic(fd, &parts) {
        let sent = linux(io::send_gathered(fd, &parts, false, &mut None))?;
        return put_u32(out, u32::try_from(sent).unwrap_or(u32::MAX));
    }
    each(iovs, count, out, |buf, len, _| io::sys_write(fd, buf, len))
}

/// `fd_pread(fd, iovs, count, offset, nread)`.
pub(super) fn pread(fd: u64, iovs: u64, count: u64, offset: u64, out: u64) -> Ret {
    each(iovs, count, out, |buf, len, done| {
        filerw::sys_pread64(fd, buf, len, offset.saturating_add(done))
    })
}

/// `fd_pwrite(fd, iovs, count, offset, nwritten)`.
pub(super) fn pwrite(fd: u64, iovs: u64, count: u64, offset: u64, out: u64) -> Ret {
    each(iovs, count, out, |buf, len, done| {
        filerw::sys_pwrite64(fd, buf, len, offset.saturating_add(done))
    })
}
