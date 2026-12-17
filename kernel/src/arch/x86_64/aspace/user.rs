//! S6, moving bytes between the kernel and the active program's memory
//! (the plan's `copy_in`/`copy_out`). On x86-64 user pages are mapped in
//! the active table beside the kernel, so each access is a plain load,
//! store or `memcpy` at the user address: a `UserAddr` becomes a pointer
//! here, and only here.
//!
//! Policy is `user_ptr`'s: it validates a range (present, user, writable,
//! copy-on-write broken, within `USER_END`) and paces long copies with poll
//! points, then calls these for the bytes. Every function here is `unsafe`
//! with the one contract below, and `#[inline(always)]`, so a copy costs
//! what the access costs.
//!
//! # Safety (every function)
//! The caller validated the user range for this access (`user_ptr`'s
//! check: present and user-readable, or writable for a store, in the
//! active address space), nothing can unmap it before the access ends (no
//! task switch in between), and the kernel range is valid and does not
//! overlap it.

use crate::mem::UserAddr;
use crate::user_ptr::Pod;

/// The `T` at `addr`, which need not be aligned.
///
/// # Safety
/// See the module docs; `addr..addr + size_of::<T>()` is readable.
#[inline(always)]
pub unsafe fn load_user<T: Pod>(addr: UserAddr) -> T {
    // SAFETY: the caller's contract (module docs); `T: Pod` is valid for any
    // bit pattern.
    unsafe { (addr.as_u64() as *const T).read_unaligned() }
}

/// Store `value` at `addr`, which need not be aligned.
///
/// # Safety
/// See the module docs; `addr..addr + size_of::<T>()` is writable.
#[inline(always)]
pub unsafe fn store_user<T: Pod>(addr: UserAddr, value: T) {
    // SAFETY: the caller's contract (module docs).
    unsafe { (addr.as_u64() as *mut T).write_unaligned(value) }
}

/// Copy `len` bytes from the user address `src` to the kernel's `dst`. `dst`
/// is a pointer, not a slice, so a caller may fill reserved but
/// uninitialized memory (a `Vec`'s spare capacity).
///
/// # Safety
/// See the module docs; `src..src + len` is readable and `dst` is valid for
/// `len` bytes of writes.
#[inline(always)]
pub unsafe fn copy_user_in(src: UserAddr, dst: *mut u8, len: usize) {
    // SAFETY: the caller's contract (module docs).
    unsafe { core::ptr::copy_nonoverlapping(src.as_u64() as *const u8, dst, len) }
}

/// Copy `src` to the user address `dst`.
///
/// # Safety
/// See the module docs; `dst..dst + src.len()` is writable.
#[inline(always)]
pub unsafe fn copy_user_out(dst: UserAddr, src: &[u8]) {
    // SAFETY: the caller's contract (module docs); `src` is kernel memory,
    // so the two cannot overlap.
    unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst.as_u64() as *mut u8, src.len()) }
}

/// Run `f` on the `len` user bytes at `addr` in place. `len` is not zero.
///
/// # Safety
/// See the module docs; the range is readable and stays mapped while `f`
/// runs (`f` does not park, switch tasks or let interrupts in).
#[inline(always)]
pub unsafe fn borrow_user<R>(addr: UserAddr, len: usize, f: impl FnOnce(&[u8]) -> R) -> R {
    // SAFETY: the caller's contract (module docs).
    f(unsafe { core::slice::from_raw_parts(addr.as_u64() as *const u8, len) })
}

/// [`borrow_user`] for a producer that fills the user bytes in place.
///
/// # Safety
/// As [`borrow_user`], and the range is writable; nothing in the kernel
/// aliases user pages.
#[inline(always)]
pub unsafe fn borrow_user_mut<R>(addr: UserAddr, len: usize, f: impl FnOnce(&mut [u8]) -> R) -> R {
    // SAFETY: the caller's contract (module docs).
    f(unsafe { core::slice::from_raw_parts_mut(addr.as_u64() as *mut u8, len) })
}
