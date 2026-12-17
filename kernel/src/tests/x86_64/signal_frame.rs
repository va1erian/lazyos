//! What only the x86-64 Linux signal frame has, for the signal suite
//! (`signal_suite::CASES` runs these in its own order): `pretcode` and
//! `sigcontext.oldmask` at their offsets, and the FP image of a frame the
//! timer sweep writes, read at XMM0's `FXSAVE` offset. The kernel is
//! soft-float, so the case writes XMM0 directly.

use crate::process::linux::abi::{self, lf};
use crate::task::signal;
use crate::tests::signal_suite::fresh;
use crate::tests::signal_suite::sweep_space::{
    check_frame, cleanup, in_space, page_word, sweep_with_active, victim, STACK_PAGE, STACK_TOP,
};
use crate::tests::*;

/// XMM0's offset in an `FXSAVE` image.
const XMM0_OFFSET: u64 = 160;
/// The same, in quadwords.
const XMM0_WORD: usize = XMM0_OFFSET as usize / 8;

/// The frame at `frame` starts with `pretcode` (the restorer its handler's
/// `ret` pops) and holds `oldmask` (the handler's mask, Linux bit order) in
/// its `sigcontext`.
pub(in crate::tests) fn check_layout(
    frame: u64,
    pretcode: u64,
    oldmask: u64,
) -> Result<(), String> {
    // SAFETY: the caller's frame was just written on a mapped test stack.
    let read = |at: u64| unsafe { core::ptr::read_volatile(at as *const u64) };
    let found = read(frame);
    check!(
        found == pretcode,
        "pretcode is {found:#x}, expected {pretcode:#x}"
    );
    let found = read(frame + lf::MCONTEXT + lf::OLDMASK);
    check!(
        found == oldmask,
        "sigcontext.oldmask is {found:#x}, expected {oldmask:#x}"
    );
    Ok(())
}

fn live_xmm0() -> u64 {
    let value: u64;
    // SAFETY: reads XMM0 into a general register; the kernel is soft-float.
    unsafe { core::arch::asm!("movq {}, xmm0", out(reg) value, options(nostack)) };
    value
}

/// The FP state a sweep puts in a frame is the *target's*: a sibling that is
/// not on the CPU is read from its saved area (not the live registers, which
/// are another task's), its handler starts clean, and neither the task on the
/// CPU nor the other victim is disturbed.
pub fn sweep_fpstate_follows_task() -> Result<(), String> {
    use crate::arch::fpu;
    fresh()?;
    let a = victim(STACK_TOP - 0x100)?;
    let b = victim(STACK_TOP - 0x500)?;
    let (pattern_a, pattern_b) = (0xaaaa_0000_0000_000a_u64, 0xbbbb_0000_0000_000b_u64);
    for (v, pattern) in [(&a, pattern_a), (&b, pattern_b)] {
        let mut image = fpu::capture(v.slot);
        image.set_word(XMM0_WORD, pattern);
        fpu::load(v.slot, &image);
    }
    // The kernel task is the one "on the CPU": its live XMM0 is its own.
    let kernel_xmm0 = 0x5151_5151_5151_5151_u64;
    // SAFETY: writes XMM0 only; the kernel is soft-float.
    unsafe { core::arch::asm!("movq xmm0, {}", in(reg) kernel_xmm0, options(nostack)) };

    sweep_with_active(&b);
    check!(check_frame(&b, "B")?, "B was not entered");
    // B's frame: find its fpstate pointer through the frame the sweep wrote.
    let b_frame = signal::frame_base(b.sp).ok_or("frame arithmetic")?;
    let b_fp = in_space(&b, || abi::fpstate_pointer(b_frame)).ok_or("B's frame unreadable")?;
    check!(
        b_fp % 64 == 0 && b_fp >= STACK_PAGE && b_fp < STACK_TOP,
        "B's fpstate pointer is {b_fp:#x}"
    );
    check!(
        page_word(b.page, b_fp - STACK_PAGE + XMM0_OFFSET) == pattern_b,
        "B's frame holds XMM0 {:#x}, expected B's {pattern_b:#x}",
        page_word(b.page, b_fp - STACK_PAGE + XMM0_OFFSET)
    );
    check!(
        fpu::capture(b.slot).word(XMM0_WORD) == 0 && fpu::saved_mxcsr(b.slot) == 0x1f80,
        "B's handler does not start from the power-on state"
    );
    check!(
        fpu::capture(a.slot).word(XMM0_WORD) == pattern_a,
        "A's saved state was disturbed by B's delivery"
    );
    check!(
        live_xmm0() == kernel_xmm0,
        "the task on the CPU lost its live XMM0: {:#x}",
        live_xmm0()
    );

    // A is entered when resumed; its frame carries A's state, not B's.
    check!(
        !task::harness::resume_delivery(a.slot),
        "resuming A ended it"
    );
    check!(check_frame(&a, "A")?, "A was not entered when resumed");
    let a_frame = signal::frame_base(a.sp).ok_or("frame arithmetic")?;
    let a_fp = in_space(&a, || abi::fpstate_pointer(a_frame)).ok_or("A's frame unreadable")?;
    check!(
        page_word(a.page, a_fp - STACK_PAGE + XMM0_OFFSET) == pattern_a,
        "A's frame holds XMM0 {:#x}, expected A's {pattern_a:#x}",
        page_word(a.page, a_fp - STACK_PAGE + XMM0_OFFSET)
    );
    cleanup(&[a, b])?;
    task::harness::reset();
    signal::harness::reset();
    Ok(())
}
