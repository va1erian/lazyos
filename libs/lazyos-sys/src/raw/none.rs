//! No gate: a host build of a portable crate (a Windows or macOS test, a
//! CPU without a backend). Every call returns `-ENOSYS` and [`exit`] spins.

/// Always `-ENOSYS`.
///
/// # Safety
///
/// None needed; `unsafe` to match the CPUs that have a gate.
#[inline(always)]
pub(super) unsafe fn syscall5(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> i64 {
    let _ = (nr, a1, a2, a3, a4, a5);
    -crate::errno::ENOSYS
}

/// Spins: there is no kernel to leave to.
#[inline(always)]
pub(super) fn exit(code: u32) -> ! {
    let _ = code;
    loop {
        core::hint::spin_loop();
    }
}
