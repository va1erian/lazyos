//! Typed, validated access to user-space addresses.
//!
//! Syscall handlers across `process::linux`, `process`, `display`, `sysinfo`
//! and `ipc::syscalls` receive a `u64` address from ring 3 and read or write a
//! primitive there (or at a byte offset from it). The address is attacker
//! controlled: the `int 0x80`/`syscall` gate runs on the caller's page table
//! with the kernel half mapped, so an unchecked read or write through a
//! user-supplied pointer is an arbitrary kernel read/write primitive.
//!
//! Every access in this module therefore goes through the same page-table
//! walk `ipc::syscalls::{copy_in, copy_out}` use ([`access_range`]): the range
//! must lie in the canonical lower half, every page must be present and
//! `USER` (and writable for a write, privatising a COW page first), and
//! not-present pages inside an `Anon`/`Heap` VMA are demand-materialised as a
//! page fault would.
//!
//! Two API families sit on that check:
//!
//! * the **fallible** `try_*` functions return [`Fault`] for a bad range. Every
//!   native syscall uses these and turns a [`Fault`] into `-EFAULT`. The
//!   exception is [`try_cstr`], which returns [`CStrError`] so a path that is
//!   merely unterminated/too long can be reported as `ENAMETOOLONG`.
//! * the **legacy infallible** primitives ([`read`], [`write`],
//!   [`copy_to`], ...) keep their old signatures for the Linux ABI shim, whose
//!   call sites have no error path. They validate too, and degrade to a safe
//!   value on a bad range: a read yields zero and a write is dropped. That closes the memory-safety hole for those sites; turning
//!   each one into a proper `-EFAULT` is the follow-up tracked in the issue that
//!   introduced the validation.
//!
//! User memory is copied, never lent out as a slice (plan rule 3): a borrowed
//! view cannot exist where the program's memory is not the kernel's, and on
//! x86 it is a view of memory another thread of the task can change. A
//! measured hot path that must not copy runs a closure on the bytes with
//! [`with_user_bytes`] or [`with_user_bytes_mut`]; the closure must not park.
//!
//! The copy seams (`arch::aspace::{load_user, copy_user_in, ...}`) take a
//! [`UserAddr`], which only the checks here make (`validate`): the
//! public functions still take the raw `u64` a syscall argument is.
//!
//! The in-kernel test suite passes kernel-stack and heap buffers to the
//! syscall surface, which a real user pointer never is. Under
//! `cfg(lazyos_tests)` validation is therefore off by default
//! ([`set_trust_kernel_pointers`]) and the tests that exercise the checks turn
//! it on. That mode works only where the kernel's buffers are in the user's
//! address space (x86-64); the harness counts the cases that lean on it
//! ([`take_trusted_uses`]), and a case that uses real user memory
//! (`tests::UserBuf`) runs on every backend.

use crate::arch::aspace;
use crate::mem::UserAddr;
use alloc::vec::Vec;
use core::mem::size_of;

/// A user range that is not mapped, not user-accessible, not writable when a
/// write was requested, or outside the canonical lower half.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fault;

/// Why [`try_cstr`] could not produce a string: the two causes need different
/// errno codes (a path that is merely too long is `ENAMETOOLONG`, unreadable
/// memory is `EFAULT`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CStrError {
    /// The bytes could not be read from user memory.
    Fault,
    /// No NUL terminator appeared within the allowed length.
    Unterminated,
}

/// Plain-old-data integers a user buffer may hold. Sealed: every implementor
/// is valid for any bit pattern, so a byte copy from user memory can never
/// forge an invalid value, and [`Pod::ZERO`] is the degraded read result.
pub trait Pod: Copy + sealed::Sealed {
    /// The all-zero value.
    const ZERO: Self;
}

mod sealed {
    pub trait Sealed {}
}

macro_rules! pod {
    ($($t:ty),*) => {$(
        impl sealed::Sealed for $t {}
        impl Pod for $t { const ZERO: Self = 0; }
    )*};
}
pod!(u8, u16, u32, u64, i32, i64);

/// Whether the harness disables validation so tests can hand the syscall
/// surface kernel buffers (see the module docs).
/// It cannot exist where a kernel buffer's address is no different from a
/// user one (WebAssembly, `arch::wasm::layout`): there it stays off, and a
/// case that hands in a kernel buffer gets the fault a program would.
#[cfg(lazyos_tests)]
static TRUST_KERNEL_POINTERS: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(TRUST_POSSIBLE);

/// Whether the trusted mode can be turned on here.
#[cfg(lazyos_tests)]
const TRUST_POSSIBLE: bool = !cfg!(target_arch = "wasm32");

/// Accesses the trusted mode let through at a kernel address since the
/// last [`take_trusted_uses`].
#[cfg(lazyos_tests)]
static TRUSTED_USES: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// How many accesses since the last call handed a kernel buffer to the copy
/// seams under the trusted mode, and start counting again. The harness
/// reports it per case (`TEST:<name>:INFO:trusted=<n>`): such a case cannot
/// run on a backend whose user memory is not the kernel's (WebAssembly) until
/// it uses real user memory (`tests::UserBuf`).
#[cfg(lazyos_tests)]
pub fn take_trusted_uses() -> usize {
    TRUSTED_USES.swap(0, core::sync::atomic::Ordering::Relaxed)
}

/// Test-harness switch: `true` skips validation (kernel buffers pass as user
/// pointers), `false` enforces it. Returns the previous setting.
#[cfg(lazyos_tests)]
pub fn set_trust_kernel_pointers(trust: bool) -> bool {
    TRUST_KERNEL_POINTERS.swap(
        trust && TRUST_POSSIBLE,
        core::sync::atomic::Ordering::Relaxed,
    )
}

/// Validate `[addr, addr + len)` for the calling task.
fn check(addr: u64, len: usize, write: bool) -> Result<(), Fault> {
    #[cfg(lazyos_tests)]
    if TRUST_KERNEL_POINTERS.load(core::sync::atomic::Ordering::Relaxed) {
        if addr >= crate::mem::layout::USER_END {
            TRUSTED_USES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
        return Ok(());
    }
    crate::ipc::syscalls::access_range(addr, len, write).map_err(|_| Fault)
}

/// [`check`], and the address the copy seams take. Inlined, so the
/// `UserAddr` costs nothing: it is `addr`, now proved. For `len == 0` the
/// check proves nothing about `addr`: never hand that address to a seam
/// (every caller here copies nothing when the length is 0).
#[inline(always)]
fn validate(addr: u64, len: usize, write: bool) -> Result<UserAddr, Fault> {
    check(addr, len, write)?;
    Ok(UserAddr::validated(addr))
}

/// Validate `[addr, addr + len)` for a read that must not change anything: as
/// [`check`], but a page that is not present is a [`Fault`] even where a page
/// fault would have materialized it (see `access_resident`).
fn check_resident(addr: u64, len: usize) -> Result<(), Fault> {
    #[cfg(lazyos_tests)]
    if TRUST_KERNEL_POINTERS.load(core::sync::atomic::Ordering::Relaxed) {
        if addr >= crate::mem::layout::USER_END {
            TRUSTED_USES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        }
        return Ok(());
    }
    crate::ipc::syscalls::access_resident(addr, len).map_err(|_| Fault)
}

/// [`check_resident`], and the address the copy seams take, as [`validate`].
#[inline(always)]
fn validate_resident(addr: u64, len: usize) -> Result<UserAddr, Fault> {
    check_resident(addr, len)?;
    Ok(UserAddr::validated(addr))
}

/// Read a `T` from `addr`.
pub fn try_read<T: Pod>(addr: u64) -> Result<T, Fault> {
    let at = validate(addr, size_of::<T>(), false)?;
    // Safety: `check` proved `addr..addr + size_of::<T>()` is a present, user
    // readable range in the active address space, and `T: Pod` is valid for
    // any bit pattern.
    Ok(unsafe { aspace::load_user(at) })
}

/// Read a `T` from `addr` only if its pages are already present and
/// user-readable: unlike [`try_read`] it never demand-materializes a page, so
/// it neither allocates a frame nor alters the address space. For reports
/// about a task that is being ended (`arch::fault_report`).
pub fn try_read_resident<T: Pod>(addr: u64) -> Result<T, Fault> {
    let at = validate_resident(addr, size_of::<T>())?;
    // SAFETY: `check_resident` proved `addr..addr + size_of::<T>()` is present
    // and user-readable in the active address space, and `T: Pod` is valid for
    // any bit pattern.
    Ok(unsafe { aspace::load_user(at) })
}

/// Copy `dst.len()` bytes from `addr` as [`try_read_resident`] reads them:
/// all of the range's pages must already be present, none is materialized.
pub fn try_copy_resident(addr: u64, dst: &mut [u8]) -> Result<(), Fault> {
    let from = validate_resident(addr, dst.len())?;
    // SAFETY: `check_resident` proved the whole range is present and readable
    // in the active address space; `dst` is kernel memory.
    unsafe { copy_pieces(from, dst.as_mut_ptr(), dst.len()) };
    Ok(())
}

/// Write `value` to `addr`.
pub fn try_write<T: Pod>(addr: u64, value: T) -> Result<(), Fault> {
    let at = validate(addr, size_of::<T>(), true)?;
    // Safety: `check` proved the range is present, user-accessible and
    // writable (COW already privatised) in the active address space.
    unsafe { aspace::store_user(at, value) };
    Ok(())
}

/// Read the `T` at `addr + index * size_of::<T>()`; `addr` is an array base.
pub fn try_read_at<T: Pod>(addr: u64, index: usize) -> Result<T, Fault> {
    let offset = index.checked_mul(size_of::<T>()).ok_or(Fault)?;
    try_read(addr.checked_add(offset as u64).ok_or(Fault)?)
}

/// The address `off` bytes past the user pointer `base`, or [`Fault`] when the
/// sum leaves the address space. `base` is attacker controlled: a plain
/// `base + off` panics the kernel (overflow checks) for a pointer near
/// `u64::MAX`, so every field offset on a user pointer goes through here.
pub fn field(base: u64, off: u64) -> Result<u64, Fault> {
    base.checked_add(off).ok_or(Fault)
}

/// As [`field`] for the infallible primitives ([`read`], [`write`], ...) that
/// have no error path: an overflowing sum saturates to `u64::MAX`, which no
/// access check accepts (it is outside the lower half), so the access
/// degrades like any other bad range instead of wrapping to a low address.
#[inline]
pub fn at(base: u64, off: u64) -> u64 {
    base.saturating_add(off)
}

/// Read the `T` at byte offset `off` of the user struct at `base`.
pub fn try_read_field<T: Pod>(base: u64, off: u64) -> Result<T, Fault> {
    try_read(field(base, off)?)
}

/// Write `value` at byte offset `off` of the user struct at `base`.
pub fn try_write_field<T: Pod>(base: u64, off: u64, value: T) -> Result<(), Fault> {
    try_write(field(base, off)?, value)
}

/// Bytes one copy moves between two poll points (`latency::window`): a
/// megabyte copy is a few hundred microseconds on hardware, far more under
/// emulation, all with interrupts off.
pub const COPY_PIECE: usize = 64 * 1024;

/// Copy `len` bytes from the user address `from` to `to` in
/// [`COPY_PIECE`]s, a poll point before each.
///
/// # Safety
/// `from..from + len` was checked readable and `to` is valid for `len`
/// bytes; a poll point never switches tasks, so the checked range stays so.
unsafe fn copy_pieces(from: UserAddr, to: *mut u8, len: usize) {
    let mut done = 0;
    while done < len {
        crate::latency::window::poll_point();
        let take = (len - done).min(COPY_PIECE);
        // SAFETY: the piece lies inside both ranges of the contract above;
        // `wrapping_add` cannot wrap inside a checked user range.
        unsafe { aspace::copy_user_in(from.wrapping_add(done as u64), to.add(done), take) };
        done += take;
    }
}

/// Validate `[addr, addr + len)` for a read (or a write) without moving a
/// byte: a destination checked before a side effect the call cannot undo.
pub fn try_access(addr: u64, len: usize, write: bool) -> Result<(), Fault> {
    check(addr, len, write)
}

/// Copy `dst.len()` bytes from `addr`.
pub fn try_copy_from(addr: u64, dst: &mut [u8]) -> Result<(), Fault> {
    let from = validate(addr, dst.len(), false)?;
    // SAFETY: `check` proved the whole range is present and readable user
    // memory in the active address space; `dst` is kernel memory.
    unsafe { copy_pieces(from, dst.as_mut_ptr(), dst.len()) };
    Ok(())
}

/// The `N` bytes at `addr`, copied.
pub fn try_read_array<const N: usize>(addr: u64) -> Result<[u8; N], Fault> {
    let mut out = [0u8; N];
    try_copy_from(addr, &mut out)?;
    Ok(out)
}

/// Run `f` on the `len` bytes at `addr` without copying them, for a measured
/// hot path (the display present, the `AF_INET` pump). `f` must not park,
/// switch tasks or let interrupts in: on x86 it sees the program's own
/// pages, which another thread could unmap once the task stops running.
pub fn with_user_bytes<R>(addr: u64, len: usize, f: impl FnOnce(&[u8]) -> R) -> Result<R, Fault> {
    let at = validate(addr, len, false)?;
    if len == 0 {
        return Ok(f(&[]));
    }
    // SAFETY: `check` proved the whole range is present and readable in the
    // active address space, and `f` (the contract above) keeps it so.
    Ok(unsafe { aspace::borrow_user(at, len, f) })
}

/// [`with_user_bytes`] for a producer that fills user memory in place; the
/// same contract for `f`.
pub fn with_user_bytes_mut<R>(
    addr: u64,
    len: usize,
    f: impl FnOnce(&mut [u8]) -> R,
) -> Result<R, Fault> {
    let at = validate(addr, len, true)?;
    if len == 0 {
        return Ok(f(&mut []));
    }
    // SAFETY: `check` proved the whole range is present and writable user
    // memory in the active address space, nothing in the kernel aliases user
    // pages, and `f` (the contract above) keeps the range mapped.
    Ok(unsafe { aspace::borrow_user_mut(at, len, f) })
}

/// Bytes [`try_read_pieces`] hands over at a time: a stack buffer, so a
/// terminal write allocates nothing.
pub const READ_PIECE: usize = 1024;

/// Hand the `len` bytes at `addr` to `f` [`READ_PIECE`] bytes at a time,
/// each piece copied (and checked) just before its call, so `f` may park:
/// the terminal writes, whose serial mirror waits for the port. Returns the
/// bytes handed over: fewer than `len` when a later piece stopped being
/// readable, [`Fault`] when the first one is not.
pub fn try_read_pieces(addr: u64, len: usize, mut f: impl FnMut(&[u8])) -> Result<usize, Fault> {
    let mut piece = [0u8; READ_PIECE];
    let mut done = 0;
    while done < len {
        crate::latency::window::poll_point();
        let take = (len - done).min(READ_PIECE);
        let at = field(addr, done as u64)?;
        if try_copy_from(at, &mut piece[..take]).is_err() {
            return if done == 0 { Err(Fault) } else { Ok(done) };
        }
        f(&piece[..take]);
        done += take;
    }
    Ok(done)
}

/// Copy `src` to `addr`.
pub fn try_copy_to(addr: u64, src: &[u8]) -> Result<(), Fault> {
    let start = validate(addr, src.len(), true)?;
    for (index, piece) in src.chunks(COPY_PIECE).enumerate() {
        crate::latency::window::poll_point();
        let at = start + (index * COPY_PIECE) as u64;
        // Safety: `check` proved `addr..addr + src.len()` is writable user
        // memory in the active address space, and a window never switches
        // tasks, so it stays so; `src` is kernel memory, so they cannot
        // overlap.
        unsafe { aspace::copy_user_out(at, piece) };
    }
    Ok(())
}

/// Why [`try_read_vec`] produced no buffer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ReadVecError {
    /// The user range is not readable (`EFAULT`).
    Fault,
    /// The kernel could not allocate the copy (`ENOMEM`).
    NoMemory,
}

/// Copy `len` bytes from `addr` into a new kernel buffer. `len` is the
/// caller's, so the allocation is fallible rather than an abort.
pub fn try_read_vec(addr: u64, len: usize) -> Result<Vec<u8>, ReadVecError> {
    let from = validate(addr, len, false).map_err(|_| ReadVecError::Fault)?;
    let mut copy = Vec::new();
    copy.try_reserve_exact(len)
        .map_err(|_| ReadVecError::NoMemory)?;
    // SAFETY: `check` proved the range readable user memory; the copy fills
    // the `len` bytes just reserved, which then hold initialized bytes.
    unsafe {
        copy_pieces(from, copy.as_mut_ptr(), len);
        copy.set_len(len);
    }
    Ok(copy)
}

/// Copy little-endian `words` to `addr` in one validated write.
pub fn try_copy_words(addr: u64, words: &[u64]) -> Result<(), Fault> {
    let mut bytes = Vec::with_capacity(words.len() * 8);
    for word in words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    try_copy_to(addr, &bytes)
}

/// Read a NUL-terminated string of at most `max` bytes (the NUL is not
/// returned). A string that is not terminated within `max` bytes is
/// [`CStrError::Unterminated`]: callers operate on the returned path, so
/// silently returning a truncated prefix could resolve to an unintended file.
/// Unreadable memory is [`CStrError::Fault`]. The scan validates one page at a
/// time, so a string that ends before an unmapped page is still readable.
pub fn try_cstr(addr: u64, max: usize) -> Result<Vec<u8>, CStrError> {
    /// Bytes copied per step, never across a page.
    const CSTR_PIECE: usize = 256;
    let mut out = Vec::new();
    let mut at = addr;
    while out.len() < max {
        let room = (crate::mem::PAGE_SIZE - crate::mem::layout::page_offset(at)) as usize;
        let take = room.min(max - out.len()).min(CSTR_PIECE);
        let mut chunk = [0u8; CSTR_PIECE];
        let chunk = &mut chunk[..take];
        try_copy_from(at, chunk).map_err(|_| CStrError::Fault)?;
        let end = chunk.iter().position(|byte| *byte == 0);
        out.extend_from_slice(&chunk[..end.unwrap_or(take)]);
        if end.is_some() {
            return Ok(out);
        }
        at = at.checked_add(take as u64).ok_or(CStrError::Fault)?;
    }
    Err(CStrError::Unterminated)
}

/// Read a `T` from `addr`; zero when the range is invalid.
///
/// # Safety
/// Kept `unsafe` for source compatibility with the pre-validation API; the
/// access itself is validated, so an invalid `addr` degrades to zero rather
/// than touching kernel memory.
#[inline]
pub unsafe fn read<T: Pod>(addr: u64) -> T {
    try_read(addr).unwrap_or(T::ZERO)
}

/// Write `value` to `addr`; dropped when the range is invalid.
///
/// # Safety
/// See [`read`].
#[inline]
pub unsafe fn write<T: Pod>(addr: u64, value: T) {
    let _ = try_write(addr, value);
}

/// Copy `src` to `addr`; dropped when the range is invalid.
///
/// # Safety
/// See [`read`].
#[inline]
pub unsafe fn copy_to(addr: u64, src: &[u8]) {
    let _ = try_copy_to(addr, src);
}

/// Read the `T` at `addr + index * size_of::<T>()`; zero when invalid.
///
/// # Safety
/// See [`read`].
#[inline]
pub unsafe fn read_at<T: Pod>(addr: u64, index: usize) -> T {
    try_read_at(addr, index).unwrap_or(T::ZERO)
}

/// Read a possibly unaligned `T` from `addr`; zero when invalid.
///
/// # Safety
/// See [`read`].
#[inline]
pub unsafe fn read_unaligned<T: Pod>(addr: u64) -> T {
    try_read(addr).unwrap_or(T::ZERO)
}

/// Write `value` to a possibly unaligned `addr`; dropped when invalid.
///
/// # Safety
/// See [`read`].
#[inline]
pub unsafe fn write_unaligned<T: Pod>(addr: u64, value: T) {
    let _ = try_write(addr, value);
}
