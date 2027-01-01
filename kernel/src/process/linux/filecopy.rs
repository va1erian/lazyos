//! `copy_file_range(2)`: [`fs::copy`](crate::fs::copy) between two descriptors.

use crate::fs::copy::{self, CopyError, End};
use crate::fs::vfs::{S_IFDIR, S_IFMT};
use crate::task::{self, Fd, FileMeta};
use crate::user_ptr;

use super::errno::{err, fs_err, EBADF, EFAULT, EFBIG, EINVAL, EISDIR, ENOMEM, EOVERFLOW};
use super::memfd::mem_err;

pub(super) fn copy_err(error: CopyError) -> u64 {
    match error {
        CopyError::Fs(error) => fs_err(error),
        CopyError::Memory(error) => mem_err(error),
        CopyError::TooLarge => err(EFBIG),
        CopyError::Overflow => err(EOVERFLOW),
        CopyError::NoMemory => err(ENOMEM),
    }
}

/// The regular file behind descriptor `fd` that can be one end of a copy.
pub(super) fn end(fd: u64) -> Result<End, u64> {
    match task::fd_clone(fd as usize) {
        Some(Fd::Vfs { ref file }) => Ok(End::File(file.clone())),
        Some(Fd::Memfd { ref mem }) => Ok(End::Memory(mem.clone())),
        Some(Fd::Closed) | None => Err(err(EBADF)),
        Some(Fd::File { ref file }) if file.meta().is_some_and(directory) => Err(err(EISDIR)),
        // A file read as a whole when it was opened, or none at all. Programs
        // then copy with `read` and `write`.
        Some(_) => Err(err(EINVAL)),
    }
}

pub(super) fn directory(meta: &FileMeta) -> bool {
    meta.mode & u32::from(S_IFMT) == u32::from(S_IFDIR)
}

/// Where a copy starts that `at` points to the offset of, or that goes by the
/// descriptor's own.
pub(super) fn start(at: u64) -> Result<Option<u64>, u64> {
    if at == 0 {
        return Ok(None);
    }
    user_ptr::try_read::<u64>(at)
        .map(Some)
        .map_err(|_| err(EFAULT))
}

/// `copy_file_range(in, *in_at, out, *out_at, len, flags)`.
pub(super) fn sys_copy_file_range(
    input: u64,
    in_at: u64,
    output: u64,
    out_at: u64,
    len: u64,
    flags: u64,
) -> u64 {
    match copy_range((input, in_at), (output, out_at), len, flags) {
        Ok(count) => count,
        Err(errno) => errno,
    }
}

fn copy_range(input: (u64, u64), output: (u64, u64), len: u64, flags: u64) -> Result<u64, u64> {
    let closed = |fd: u64| task::fd_kind(fd as usize) == task::FdKind::Closed;
    if closed(input.0) || closed(output.0) {
        return Err(err(EBADF));
    }
    let (from_at, to_at) = (start(input.1)?, start(output.1)?);
    if flags as u32 != 0 {
        return Err(err(EINVAL));
    }
    let (from, to) = (end(input.0)?, end(output.0)?);
    if !from.readable() || !to.writable() || to.append() {
        return Err(err(EBADF));
    }
    let given = [from_at, to_at];
    if given.iter().flatten().any(|at| (*at as i64) < 0) {
        return Err(err(EINVAL));
    }
    let from_start = from_at.unwrap_or_else(|| from.offset());
    let to_start = to_at.unwrap_or_else(|| to.offset());
    let count = copy::range(&from, from_start, &to, to_start, len).map_err(copy_err)?;
    // The bytes are written, so both move, whatever the other does.
    let read = moved(&from, input.1, from_start + count);
    let written = moved(&to, output.1, to_start + count);
    read.and(written).map(|()| count)
}

/// Say where the next copy would start: where `at` points, or by the
/// descriptor's own offset.
pub(super) fn moved(end: &End, at: u64, offset: u64) -> Result<(), u64> {
    if at == 0 {
        end.set_offset(offset);
        return Ok(());
    }
    user_ptr::try_write::<u64>(at, offset).map_err(|_| err(EFAULT))
}
