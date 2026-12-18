//! The WebAssembly gate: a call of the program module's `lazyos.syscall`
//! import, which the kernel instance on the task's Worker exports
//! (docs/arch-abstraction-plan.md 5.2; the kernel's side is
//! `kernel/src/arch/wasm/program.rs`). The convention is frozen in
//! `abi/syscalls.abi` (`cpu wasm32`, stage WA2b): the number and six
//! argument words are the call's parameters, the result its return value (a
//! value, or a negative errno); nothing else is touched, since a
//! WebAssembly call has no registers to clobber.

#[link(wasm_import_module = "lazyos")]
extern "C" {
    /// The native syscall `nr` with six argument words.
    #[link_name = "syscall"]
    fn lazyos_syscall(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64, a6: u64) -> i64;
}

/// One native syscall with five arguments; the call's result.
///
/// # Safety
///
/// As [`super::syscall5`].
#[inline(always)]
pub(super) unsafe fn syscall5(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> i64 {
    // SAFETY: the gate's convention (module docs); the caller upholds the
    // pointer contract of `super::syscall5`.
    unsafe { lazyos_syscall(nr, a1, a2, a3, a4, a5, 0) }
}

/// Syscall 0 (`exit`) with `code`; never returns.
#[inline(always)]
pub(super) fn exit(code: u32) -> ! {
    // SAFETY: syscall 0 takes no pointer; the kernel ends the task in it.
    unsafe { lazyos_syscall(crate::nr::EXIT, u64::from(code), 0, 0, 0, 0, 0) };
    // The kernel does not return from `exit`; a host that did ends here.
    core::arch::wasm32::unreachable()
}
