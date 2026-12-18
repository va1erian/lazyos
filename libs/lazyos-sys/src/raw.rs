//! The native gate: the only place userspace enters the kernel.
//!
//! One backend per CPU issues the trap with that CPU's register convention
//! (the `cpu` lines of `abi/syscalls.abi`): `raw/x86_64.rs` (`int 0x80`)
//! and `raw/wasm32.rs` (the `lazyos.syscall` import, its lines pending
//! until stage WA2b), a `raw/<cpu>.rs`
//! beside them for another CPU. A build for a CPU without one gets
//! `raw/none.rs`: every call returns `-ENOSYS` and [`exit`] spins. The
//! choice is by CPU alone, so an x86-64 host build gets the real gate.
//!
//! Every function here is `unsafe`: an argument may be a pointer the kernel
//! reads or writes, and only the typed wrappers know which. The kernel
//! validates each pointer against the caller's address space, so a bad one
//! fails with `-EFAULT`, but a *valid* one the kernel writes through must not
//! alias anything Rust holds a reference to.

#[cfg(not(any(target_arch = "x86_64", target_arch = "wasm32")))]
#[path = "raw/none.rs"]
mod cpu;
#[cfg(target_arch = "wasm32")]
#[path = "raw/wasm32.rs"]
mod cpu;
#[cfg(target_arch = "x86_64")]
#[path = "raw/x86_64.rs"]
mod cpu;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) use cpu::linux_uname;

/// One native syscall with five arguments; the raw `rax` value.
///
/// # Safety
///
/// Every argument the syscall `nr` treats as a pointer must be valid for the
/// access the kernel makes through it (its documented length, read or
/// write), for the duration of the call, and a buffer the kernel writes must
/// not be aliased by a live shared reference.
#[inline]
pub unsafe fn syscall5(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> i64 {
    // SAFETY: forwarded; the caller upholds the contract above.
    unsafe { cpu::syscall5(nr, a1, a2, a3, a4, a5) }
}

/// [`syscall5`] with three arguments (`r10` and `r8` are zero).
///
/// # Safety
///
/// As [`syscall5`].
#[inline]
pub unsafe fn syscall3(nr: u64, a1: u64, a2: u64, a3: u64) -> i64 {
    // SAFETY: forwarded; the caller upholds `syscall5`'s contract.
    unsafe { syscall5(nr, a1, a2, a3, 0, 0) }
}

/// [`syscall5`] with two arguments.
///
/// # Safety
///
/// As [`syscall5`].
#[inline]
pub unsafe fn syscall2(nr: u64, a1: u64, a2: u64) -> i64 {
    // SAFETY: forwarded; the caller upholds `syscall5`'s contract.
    unsafe { syscall5(nr, a1, a2, 0, 0, 0) }
}

/// [`syscall5`] with one argument.
///
/// # Safety
///
/// As [`syscall5`].
#[inline]
pub unsafe fn syscall1(nr: u64, a1: u64) -> i64 {
    // SAFETY: forwarded; the caller upholds `syscall5`'s contract.
    unsafe { syscall5(nr, a1, 0, 0, 0, 0) }
}

/// A syscall with no arguments and no pointers: always safe to issue.
#[inline]
pub fn syscall0(nr: u64) -> i64 {
    // SAFETY: no argument reaches the kernel, so no pointer crosses the gate.
    unsafe { syscall5(nr, 0, 0, 0, 0, 0) }
}

/// Terminate the calling task with `code` (syscall 0); never returns.
pub fn exit(code: u32) -> ! {
    cpu::exit(code)
}
