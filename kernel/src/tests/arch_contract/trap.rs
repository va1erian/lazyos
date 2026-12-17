//! S7, traps and execution: the context a new task starts from and the
//! frame accessors. The cases build frames with `exec::new_*context` and
//! read them back through `TrapFrame` and `UserContext`, naming no
//! register. The round trip through every gate is `round_trip`.

use super::*;
use crate::arch::exec;
use crate::arch::trap::{TrapFrame, UserContext};

/// A kernel-half entry point for a kernel context (never run).
const KERNEL_ENTRY: u64 = crate::mem::layout::KERNEL_BASE + 0x0010_0000;

/// A kernel stack stand-in the contexts are built on.
fn stack() -> (Vec<u64>, u64) {
    let words = alloc::vec![0u64; 64];
    let top = words.as_ptr() as u64 + 64 * 8;
    (words, top & !0xF)
}

/// A new user context resumes in user mode at its entry with its stack, and
/// a context written into the frame reads back unchanged.
pub fn context_round_trips_through_a_frame() -> Result<(), String> {
    let (_words, top) = stack();
    // SAFETY: `top` ends a buffer this case owns and nothing runs on.
    let base = unsafe { exec::new_context(top, 0x0040_1000, 0x0050_0000) };
    check!(
        base < top && top - base == exec::FRAME_BYTES,
        "frame at {base:#x}"
    );
    // SAFETY: the frame just built.
    let frame = unsafe { TrapFrame::saved(base) };
    check!(frame.user_mode(), "a new program's frame is not a user one");
    check!(frame.pc() == 0x0040_1000, "pc {:#x}", frame.pc());
    check!(frame.sp() == 0x0050_0000, "sp {:#x}", frame.sp());
    let mut ctx = frame.user_context();
    check!(ctx.ret() == 0 && ctx.arg(0) == 0, "registers not zero");
    // The return value first: where it shares a register with the first
    // argument (arm64's x0), entering the handler must win.
    ctx.set_ret(0x99);
    ctx.enter_handler(
        0x0040_2000,
        0x0050_1000,
        0x0040_3000,
        7,
        Some((0x1234, 0x5678)),
    );
    frame.set_user_context(&ctx);
    let back = frame.user_context();
    check!(
        back == ctx,
        "context changed through the frame: {back:?} vs {ctx:?}"
    );
    check!(
        back.arg(0) == 7 && back.arg(1) == 0x1234 && back.arg(2) == 0x5678,
        "handler arguments {:#x} {:#x} {:#x}",
        back.arg(0),
        back.arg(1),
        back.arg(2)
    );
    check!(
        frame.pc() == 0x0040_2000 && frame.sp() == 0x0050_1000,
        "pc/sp"
    );
    Ok(())
}

/// A thread starts from its creator's context returning 0 on its own stack;
/// a kernel context runs in kernel mode at its entry.
pub fn thread_and_kernel_contexts() -> Result<(), String> {
    let (_words, top) = stack();
    let mut creator = UserContext::default();
    creator.set_ret(0x55);
    creator.enter_handler(0x0040_3000, 0x0050_2000, 0x0040_4000, 1, Some((2, 3)));
    // SAFETY: as in `context_round_trips_through_a_frame`.
    let base = unsafe { exec::new_thread_context(top, &creator, 0x0050_4000) };
    // SAFETY: the frame just built.
    let child = unsafe { TrapFrame::saved(base) }.user_context();
    check!(child.ret() == 0, "the child does not see 0 returned");
    check!(child.pc() == creator.pc(), "child pc {:#x}", child.pc());
    check!(child.sp() == 0x0050_4000, "child sp {:#x}", child.sp());
    // Not the first argument: where it is the return register (arm64's
    // x0), the child's 0 replaces it.
    check!(
        (1..3).all(|n| child.arg(n) == creator.arg(n)),
        "the child lost its creator's argument registers"
    );
    // On x86-64 the first argument (`rdi`) is not the return register: the
    // child keeps it too.
    #[cfg(target_arch = "x86_64")]
    check!(
        child.arg(0) == creator.arg(0),
        "the child lost its first argument"
    );
    // SAFETY: as above.
    let base = unsafe { exec::new_kernel_context(top, KERNEL_ENTRY) };
    // SAFETY: the frame just built.
    let frame = unsafe { TrapFrame::saved(base) };
    check!(!frame.user_mode(), "a kernel context says user mode");
    check!(frame.pc() == KERNEL_ENTRY, "kernel pc {:#x}", frame.pc());
    check!(
        frame.sp() < top && frame.sp() >= base,
        "kernel sp {:#x}",
        frame.sp()
    );
    Ok(())
}

/// Restarting a syscall puts its number back and moves the pc back.
pub fn restart_rewinds_the_call() -> Result<(), String> {
    let mut ctx = UserContext::default();
    ctx.set_pc(0x0040_1002);
    ctx.set_ret(-4i64 as u64);
    ctx.restart_syscall(61);
    check!(ctx.syscall_nr() == 61, "nr {}", ctx.syscall_nr());
    check!(ctx.pc() < 0x0040_1002, "pc {:#x} not rewound", ctx.pc());
    Ok(())
}

/// The `syscall` gate's frame (`arch::trap::syscall`), read where `clone`
/// reads its creator's: below a task's own kernel stack top, not through
/// this CPU's syscall stack. A user pc parked there as the gate leaves it
/// comes back as the context's `pc`, with the result it is given.
pub fn syscall_context_reads_the_stack_it_names() -> Result<(), String> {
    let (_words, top) = stack();
    let pc = 0x0040_2468;
    // SAFETY: `top` ends a buffer this case owns and nothing runs on.
    let ctx = unsafe {
        crate::arch::trap::syscall::set_parked_pc(top, pc);
        crate::arch::trap::syscall::context_below(top, 9)
    };
    check!(ctx.pc() == pc, "pc {:#x}, parked {pc:#x}", ctx.pc());
    check!(ctx.ret() == 9, "ret {}", ctx.ret());
    Ok(())
}

/// Soak: 100,000 pcs parked on two stacks in turn, each read back from its
/// own stack and never from the other.
pub fn syscall_context_soak() -> Result<(), String> {
    let (_a, top_a) = stack();
    let (_b, top_b) = stack();
    for round in 0..100_000u64 {
        let (pc_a, pc_b) = (0x0040_0000 + round * 16, 0x0080_0000 + round * 16);
        // SAFETY: both buffers belong to this case and nothing runs on them.
        let (a, b) = unsafe {
            crate::arch::trap::syscall::set_parked_pc(top_a, pc_a);
            crate::arch::trap::syscall::set_parked_pc(top_b, pc_b);
            (
                crate::arch::trap::syscall::context_below(top_a, round),
                crate::arch::trap::syscall::context_below(top_b, round),
            )
        };
        check!(
            a.pc() == pc_a && b.pc() == pc_b && a.ret() == round,
            "round {round}: {:#x} {:#x}",
            a.pc(),
            b.pc()
        );
    }
    Ok(())
}
