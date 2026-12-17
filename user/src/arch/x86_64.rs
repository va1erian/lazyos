//! The x86-64 side of [`crate::arch`].

/// The CPU's cycle counter (`rdtsc`): only differences mean anything, and
/// the kernel says how fast it runs (`PERF:clock`).
#[inline(always)]
pub fn cycles() -> u64 {
    // SAFETY: `rdtsc` only reads the time-stamp counter.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Execute a privileged instruction (`cli`) in user mode: #GP, which the
/// kernel turns into SIGSEGV. Returns only if the CPU let it through.
#[inline(never)]
pub fn privileged_instruction() {
    // SAFETY: deliberately faults; `cli` is a privileged instruction (#GP in
    // ring 3), so the CPU refuses it before it has any effect.
    unsafe { core::arch::asm!("cli", options(nomem, nostack)) };
}

/// Divide by zero with the integer divider: #DE, which the kernel turns
/// into SIGFPE. Returns only if the CPU did not trap.
#[inline(never)]
pub fn divide_by_zero() {
    let zero = core::hint::black_box(0u64);
    let quotient: u64;
    // SAFETY: deliberately faults with #DE; `div` reads and writes only the
    // named registers.
    unsafe {
        core::arch::asm!("div {0}", in(reg) zero, inout("rax") 1u64 => quotient, out("rdx") _, options(nomem, nostack));
    }
    core::hint::black_box(quotient);
}

/// Execute the architecturally undefined opcode (`ud2`): #UD, which the
/// kernel turns into SIGILL.
#[inline(never)]
pub fn undefined_instruction() {
    // SAFETY: deliberately faults; `ud2` is the architecturally undefined opcode.
    unsafe { core::arch::asm!("ud2", options(nomem, nostack)) };
}
