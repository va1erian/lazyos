//! Which RFLAGS bits a `rt_sigreturn` frame may set (the x86-64 half of
//! `signal_suite::hardening`, run in its order): never IOPL, never `IF`
//! clear, the user flags (here TF) kept, NT/VM/ID junk dropped.

use crate::task::signal::{self, harden};
use crate::tests::signal_suite::{frame_with, fresh, sane_regs};
use crate::tests::*;

const RFLAGS_IF: u64 = 1 << 9;
const RFLAGS_IOPL: u64 = 0b11 << 12;
const RFLAGS_TF: u64 = 1 << 8;
/// Bit 1 always reads as one.
const RFLAGS_FIXED: u64 = 0x2;

/// IOPL=3, IF clear, NT/VM/ID junk in a forged frame: the flags come back
/// safe, and TF, a flag user code may set, survives.
pub fn sigreturn_flags_are_sanitised() -> Result<(), String> {
    fresh()?;
    let stack = UserStack::new()?;
    let mut forged = sane_regs();
    forged.set_flags(RFLAGS_IOPL | RFLAGS_TF | 0x0020_0000 | 0x4000 | 0x2_0000);
    let rsp = frame_with(&forged, &stack)?;
    let (restored, _) = harden::restore_frame(rsp).ok_or("flag-only forgery was refused")?;
    let flags = restored.flags();
    check!(flags & RFLAGS_IOPL == 0, "IOPL survived: {flags:#x}");
    check!(flags & RFLAGS_IF != 0, "IF was not forced on: {flags:#x}");
    check!(flags & RFLAGS_TF != 0, "user flag TF was dropped");
    check!(
        flags & !(RFLAGS_IF | RFLAGS_TF | RFLAGS_FIXED) == 0,
        "unexpected flag bits: {flags:#x}"
    );
    check!(
        crate::arch::trap::sanitize_flags(0) == RFLAGS_IF | RFLAGS_FIXED,
        "zero flags did not gain IF and the reserved bit"
    );
    signal::harness::reset();
    Ok(())
}

/// Soak: no flags word, however hostile, sanitises to IOPL, `IF` clear or
/// the fixed bit clear.
pub fn sanitize_flags_soak() -> Result<(), String> {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    for _ in 0..100_000 {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let flags = crate::arch::trap::sanitize_flags(seed);
        check!(
            flags & RFLAGS_IOPL == 0 && flags & RFLAGS_IF != 0 && flags & RFLAGS_FIXED != 0,
            "sanitize_flags({seed:#x}) -> {flags:#x}"
        );
    }
    Ok(())
}
