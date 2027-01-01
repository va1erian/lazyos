//! The structures x86-64 Linux lays out differently from the generic
//! 64-bit ABI (`include/uapi/asm-generic`): `struct stat` and the packed
//! `struct epoll_event`. The neutral handlers gather the values; these
//! write and read the bytes. Every other structure the personality passes
//! (`statx`, `statfs`, `timespec`, `sigaction`, `stack_t`, `rusage`, ...)
//! has the generic layout and is encoded by its handler.

use crate::process::linux::stat::Attrs;

use crate::process::linux::uaccess::{write_u32, write_u64};
use crate::user_ptr;

/// `open`'s `O_DIRECTORY`: the generic value here (`0o200000`); arm64 and a
/// few other CPUs override it in their own `fcntl.h`, as they do
/// [`O_NOFOLLOW`], and `O_DIRECT` and `O_LARGEFILE`, which the kernel does not
/// interpret.
pub(crate) const O_DIRECTORY: u64 = 0o200000;
/// `open`'s `O_NOFOLLOW`, the generic value.
pub(crate) const O_NOFOLLOW: u64 = 0o400000;

/// Fill a `struct stat` at `buf`: `st_dev` 0, `st_ino` 8, `st_nlink` 16,
/// `st_mode` 24, `st_uid` 28, `st_gid` 32, `st_rdev` 40, `st_size` 48,
/// `st_blksize` 56, `st_blocks` 64, then the three `timespec`s from 72; 144
/// bytes (`arch/x86/include/uapi/asm/stat.h`). The generic layout has
/// `st_mode` before a 32-bit `st_nlink`.
pub(in crate::process::linux) fn fill_stat(buf: u64, attrs: &Attrs) {
    if buf == 0 {
        return;
    }
    // Zero the whole struct through the validated path; a bad buffer writes
    // nothing at all (the field writes below are validated too).
    if user_ptr::try_copy_to(buf, &[0u8; 144]).is_err() {
        return;
    }
    write_u64(user_ptr::at(buf, 8), attrs.ino);
    write_u64(user_ptr::at(buf, 16), u64::from(attrs.nlink)); // st_nlink
    write_u32(user_ptr::at(buf, 24), attrs.mode); // st_mode
    write_u32(user_ptr::at(buf, 28), attrs.uid); // st_uid
    write_u32(user_ptr::at(buf, 32), attrs.gid); // st_gid
    write_u64(user_ptr::at(buf, 48), attrs.size); // st_size
    write_u64(user_ptr::at(buf, 56), 4096); // st_blksize
    write_u64(user_ptr::at(buf, 64), attrs.size.div_ceil(512)); // st_blocks
    write_u64(user_ptr::at(buf, 72), attrs.times.atime as u64); // st_atime (`_nsec` stays zero)
    write_u64(user_ptr::at(buf, 88), attrs.times.mtime as u64); // st_mtime
    write_u64(user_ptr::at(buf, 104), attrs.times.ctime as u64); // st_ctime
}

/// Read a user `struct epoll_event` (packed on x86_64: `u32 events`, `u64 data`
/// at offset 4). The struct is packed, so both fields may be unaligned.
pub(crate) fn read_epoll_event(ptr: u64) -> (u32, u64) {
    // Safety: user `struct epoll_event` (the syscall ABI's contract).
    let events = unsafe { user_ptr::read_unaligned::<u32>(ptr) };
    // Safety: same struct, packed `data` field at offset 4.
    let data = unsafe { user_ptr::read_unaligned::<u64>(user_ptr::at(ptr, 4)) };
    (events, data)
}

/// Write the ready list as packed `struct epoll_event`s, returning the count.
pub(crate) fn write_epoll_events(ptr: u64, ready: &[(u32, u64)]) -> u64 {
    for (index, (events, data)) in ready.iter().enumerate() {
        let base = user_ptr::at(ptr, (index as u64).saturating_mul(12));
        // Safety: user `struct epoll_event` array (the syscall ABI's contract);
        // the packed 12-byte stride leaves both fields unaligned.
        unsafe {
            user_ptr::write_unaligned::<u32>(base, *events);
            user_ptr::write_unaligned::<u64>(user_ptr::at(base, 4), *data);
        }
    }
    ready.len() as u64
}
