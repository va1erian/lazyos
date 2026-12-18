//! The copy seams: user memory of the running space, reached page by page
//! through its table and copied to or from kernel memory, or, for a
//! program's own memory, through the host (`program`). `user_ptr`
//! checked every range first, so a page that is not there is a kernel bug
//! and stops the kernel (a WebAssembly trap), never a stray access.

use super::{loaded, spaces::SPACES};
use crate::mem::{PhysAddr, UserAddr, PAGE_SIZE};
use crate::user_ptr::Pod;
use core::mem::size_of;

/// The kernel pointer to user byte `va` of the running space, and how many
/// bytes of its page follow it (at most `len`).
fn piece(va: u64, len: usize) -> (*mut u8, usize) {
    let page = va & !(PAGE_SIZE - 1);
    let frame = SPACES
        .lock()
        .table(loaded())
        .and_then(|table| table.get(&page).map(|leaf| leaf.frame));
    let Some(frame) = frame else {
        panic!("user page {page:#x} vanished after its check");
    };
    let within = (va - page) as usize;
    let take = len.min(PAGE_SIZE as usize - within);
    let at = crate::mem::phys_view(PhysAddr::new(frame.as_u64() + within as u64), take);
    (at, take)
}

/// Walk `[addr, addr + len)` a page at a time: `step(kernel_ptr, done, n)`.
fn walk(addr: UserAddr, len: usize, mut step: impl FnMut(*mut u8, usize, usize)) {
    let mut done = 0;
    while done < len {
        let (at, take) = piece(addr.as_u64() + done as u64, len - done);
        step(at, done, take);
        done += take;
    }
}

/// Read a `T` from user memory of the running space.
///
/// # Safety
///
/// `user_ptr` checked the range first.
pub unsafe fn load_user<T: Pod>(addr: UserAddr) -> T {
    let mut value = T::ZERO;
    let out = (&mut value as *mut T).cast::<u8>();
    // SAFETY: `value` holds `size_of::<T>()` bytes, any of which make a
    // valid `T: Pod`.
    unsafe { copy_user_in(addr, out, size_of::<T>()) };
    value
}

/// Write a `T` to user memory of the running space.
///
/// # Safety
///
/// As [`load_user`].
pub unsafe fn store_user<T: Pod>(addr: UserAddr, value: T) {
    // SAFETY: `value` is `size_of::<T>()` initialised bytes of plain data.
    let bytes =
        unsafe { core::slice::from_raw_parts((&value as *const T).cast::<u8>(), size_of::<T>()) };
    // SAFETY: the caller's contract is ours.
    unsafe { copy_user_out(addr, bytes) };
}

/// Copy `len` bytes of user memory at `src` to `dst`.
///
/// # Safety
///
/// As [`load_user`]; `dst` holds `len` bytes.
pub unsafe fn copy_user_in(src: UserAddr, dst: *mut u8, len: usize) {
    if super::program::loaded_here() {
        // SAFETY: the caller's contract is the helper's.
        return unsafe { super::program::copy_in(src, dst, len) };
    }
    walk(src, len, |at, done, take| {
        // SAFETY: `at` is `take` bytes of a mapped frame (`piece`), and
        // `dst + done` is inside the caller's `len` bytes; a frame and a
        // kernel buffer the caller owns do not overlap.
        unsafe { core::ptr::copy_nonoverlapping(at, dst.add(done), take) };
    });
}

/// Copy `src` to user memory at `dst`.
///
/// # Safety
///
/// As [`load_user`].
pub unsafe fn copy_user_out(dst: UserAddr, src: &[u8]) {
    if super::program::loaded_here() {
        return super::program::copy_out(dst, src);
    }
    walk(dst, src.len(), |at, done, take| {
        // SAFETY: as in `copy_user_in`, the other way round.
        unsafe { core::ptr::copy_nonoverlapping(src.as_ptr().add(done), at, take) };
    });
}

/// Run `f` on `len` bytes of user memory at `addr`, copied out first.
///
/// # Safety
///
/// As [`load_user`].
pub unsafe fn borrow_user<R>(addr: UserAddr, len: usize, f: impl FnOnce(&[u8]) -> R) -> R {
    let mut bytes = alloc::vec![0u8; len];
    // SAFETY: the caller's contract; `bytes` holds `len` bytes.
    unsafe { copy_user_in(addr, bytes.as_mut_ptr(), len) };
    f(&bytes)
}

/// Run `f` on `len` writable bytes of user memory at `addr`: a copy, written
/// back when `f` returns.
///
/// # Safety
///
/// As [`load_user`].
pub unsafe fn borrow_user_mut<R>(addr: UserAddr, len: usize, f: impl FnOnce(&mut [u8]) -> R) -> R {
    let mut bytes = alloc::vec![0u8; len];
    // SAFETY: the caller's contract; `bytes` holds `len` bytes.
    unsafe { copy_user_in(addr, bytes.as_mut_ptr(), len) };
    let result = f(&mut bytes);
    // SAFETY: as above, the range was checked writable.
    unsafe { copy_user_out(addr, &bytes) };
    result
}
