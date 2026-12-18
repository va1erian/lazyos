//! The program's values as the WASI calls read and write them: every
//! pointer and length is the program's, checked by the copy seams
//! (`user_ptr`), and every count is bounded before it sizes anything.

use alloc::string::String;
use alloc::vec::Vec;

use crate::user_ptr;
use wasiabi::errno;
use wasiabi::layout::{self, IOVEC_BYTES as IOVEC};

/// Longest path a WASI call names, in bytes (Linux's `PATH_MAX`).
pub(super) const PATH_MAX: u64 = 4096;
/// Most iovecs one call takes (Linux's `IOV_MAX`).
pub(super) const IOV_MAX: u64 = 1024;

/// Write `value` at `ptr`.
pub(super) fn put_u32(ptr: u64, value: u32) -> Result<(), u16> {
    user_ptr::try_write::<u32>(ptr, value).map_err(|_| errno::FAULT)
}

/// Write `value` at `ptr`.
pub(super) fn put_u64(ptr: u64, value: u64) -> Result<(), u16> {
    user_ptr::try_write::<u64>(ptr, value).map_err(|_| errno::FAULT)
}

/// Copy `bytes` to `ptr`.
pub(super) fn put(ptr: u64, bytes: &[u8]) -> Result<(), u16> {
    if bytes.is_empty() {
        return Ok(());
    }
    user_ptr::try_copy_to(ptr, bytes).map_err(|_| errno::FAULT)
}

/// Read `len` bytes at `ptr` (`len` bounded by the caller).
pub(super) fn bytes(ptr: u64, len: u64) -> Result<Vec<u8>, u16> {
    let len = usize::try_from(len).map_err(|_| errno::FAULT)?;
    user_ptr::try_read_vec(ptr, len).map_err(|error| match error {
        user_ptr::ReadVecError::Fault => errno::FAULT,
        user_ptr::ReadVecError::NoMemory => errno::NOMEM,
    })
}

/// The path of `len` bytes at `ptr`: no NUL, UTF-8 (a name that is not
/// cannot exist here), at most [`PATH_MAX`] bytes.
pub(super) fn path(ptr: u64, len: u64) -> Result<String, u16> {
    if len > PATH_MAX {
        return Err(errno::NAMETOOLONG);
    }
    let raw = bytes(ptr, len)?;
    if raw.contains(&0) {
        return Err(errno::INVAL);
    }
    String::from_utf8(raw).map_err(|_| errno::ILSEQ)
}

/// The `count` iovecs at `ptr`, as `(buffer, length)` pairs.
pub(super) fn iovecs(ptr: u64, count: u64) -> Result<Vec<(u64, u64)>, u16> {
    if count > IOV_MAX {
        return Err(errno::INVAL);
    }
    let raw = bytes(ptr, count * IOVEC as u64)?;
    Ok(raw
        .chunks_exact(IOVEC)
        .map(|entry| {
            let mut one = [0u8; IOVEC];
            one.copy_from_slice(entry);
            let (buf, len) = layout::iovec(&one);
            (u64::from(buf), u64::from(len))
        })
        .collect())
}
