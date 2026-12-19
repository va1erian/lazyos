//! Execution contexts (S7): the first frame of a new task, the switch
//! between tasks, and the per-task CPU state the scheduler hands over at a
//! switch (data selectors, thread pointer, floating point).
//!
//! A task's saved context is the address of a [`TrapFrame`] in the saved
//! layout on its kernel stack (`Task::frame`). A new task gets one built
//! here, shaped as if the scheduler gate had switched it out, so its first
//! run is an ordinary resume.

mod switch;

pub use switch::{resume, switch, timer_isr, yield_isr, YIELD_VECTOR};

use super::gdt;
use super::trap::{TrapFrame, UserContext};
use x86_64::instructions::segmentation::{Segment, CS, SS};

/// Whether every task runs on a host thread of its own (WebAssembly's Worker
/// per task, docs/arch-abstraction-plan.md 5.2). Then nothing switches
/// contexts: [`switch`] parks the calling thread until its task is picked
/// again, the host schedules the threads, and a preemption point has no
/// task to hand the CPU to. x86-64 switches stacks on its CPUs.
pub const HOST_THREADS: bool = false;

/// Words of a saved frame: 15 general registers, then RIP, CS, RFLAGS, RSP
/// and SS (docs/architecture/tasks.md, "Entry stub contract").
const FRAME_WORDS: u64 = 20;
/// Bytes at the bottom of a kernel stack the backend keeps for itself (a
/// canary): none, a guard page catches an overflow here.
pub const STACK_RESERVED: u64 = 0;

/// Prepare a new kernel stack topping at `top`: nothing to do here.
#[inline(always)]
pub fn arm_stack(_top: u64) {}
/// Bytes a saved frame takes at the top of a fresh kernel stack.
pub const FRAME_BYTES: u64 = FRAME_WORDS * 8;
/// RFLAGS.IF.
const FLAGS_IF: u64 = 1 << 9;
/// RFLAGS bit 1, which always reads as one.
const FLAGS_FIXED: u64 = 1 << 1;

/// Write a frame at the top of the kernel stack `kstack_top` resuming with
/// `ctx` in the given code and stack segments, and return its base.
///
/// # Safety
/// `kstack_top - FRAME_BYTES .. kstack_top` must be a kernel stack nobody
/// runs on or reads meanwhile.
unsafe fn write_frame(kstack_top: u64, ctx: &UserContext, cs: u64, ss: u64) -> u64 {
    let base = kstack_top - FRAME_BYTES;
    // SAFETY: the caller's contract; the layout is the saved one.
    let frame = unsafe { TrapFrame::saved(base) };
    frame.set_user_context(ctx);
    frame.set_segments(cs, ss);
    base
}

/// A new user program's first context: every general register zero, at
/// `entry` with the stack at `user_sp` and interrupts enabled. Returns the
/// frame's base, the task's saved context.
///
/// # Safety
/// As [`write_frame`]: the top of a kernel stack no task runs on.
pub unsafe fn new_context(kstack_top: u64, entry: u64, user_sp: u64) -> u64 {
    let selectors = gdt::selectors();
    let ctx = UserContext {
        rip: entry,
        rsp: user_sp,
        rflags: FLAGS_IF | FLAGS_FIXED,
        ..UserContext::default()
    };
    // SAFETY: the caller's contract.
    unsafe {
        write_frame(
            kstack_top,
            &ctx,
            selectors.user_code as u64,
            selectors.user_data as u64,
        )
    }
}

/// A new thread's (or fork child's) first context: its creator's registers
/// as the creator's syscall entry captured them, returning 0 from the call,
/// with its own stack pointer `user_sp`. `syscall` left the resume address
/// and flags in `rcx` and `r11`, so those come back holding them.
///
/// # Safety
/// As [`new_context`].
pub unsafe fn new_thread_context(kstack_top: u64, creator: &UserContext, user_sp: u64) -> u64 {
    let selectors = gdt::selectors();
    let mut ctx = *creator;
    ctx.rcx = creator.rip;
    ctx.r11 = creator.rflags;
    ctx.rflags = creator.rflags | FLAGS_IF;
    ctx.rsp = user_sp;
    ctx.set_ret(0);
    // SAFETY: the caller's contract.
    unsafe {
        write_frame(
            kstack_top,
            &ctx,
            selectors.user_code as u64,
            selectors.user_data as u64,
        )
    }
}

/// A kernel context that enters `entry` in ring 0 with interrupts off (it
/// runs like a syscall body and naps to take interrupts), on the stack
/// below `kstack_top`.
///
/// # Safety
/// As [`new_context`].
pub unsafe fn new_kernel_context(kstack_top: u64, entry: u64) -> u64 {
    let ctx = UserContext {
        rip: entry,
        // As after a `call`: sp + 8 is 16-aligned at the function's entry.
        rsp: kstack_top - 8,
        rflags: FLAGS_FIXED,
        ..UserContext::default()
    };
    // SAFETY: the caller's contract.
    unsafe {
        write_frame(
            kstack_top,
            &ctx,
            u64::from(CS::get_reg().0),
            u64::from(SS::get_reg().0),
        )
    }
}

/// The user program counter a task entered the kernel from, and whether the
/// outermost frame on its kernel stack is a user one at all.
///
/// An interrupt, exception or `int 0x80` from user mode leaves the CPU's
/// `rip, cs, rflags, rsp, ss` at the very top of the kernel stack; a `syscall`
/// leaves the entry stub's `rsp, rflags, rip` there (`arch::trap::syscall`). A task
/// that is runnable with a *kernel* frame saved but a user frame on top was
/// only interrupted from user mode and is on its way back (an IRQ stub's
/// `preempt_point` switched it out): not stuck in the kernel.
///
/// # Safety
/// `kstack_top` must be the `kstack_top` of a live task other than the
/// running one, whose kernel stack has at least 40 readable bytes below it.
pub unsafe fn outer_user_pc(kstack_top: u64, linux_syscall: bool) -> (u64, bool) {
    let word = |back: u64| {
        // SAFETY: the caller guarantees the top 40 bytes of the stack are mapped.
        unsafe { core::ptr::read_volatile((kstack_top - back) as *const u64) }
    };
    if linux_syscall {
        // `syscall` stub: user RSP, RFLAGS, RIP pushed in that order.
        (word(24), true)
    } else {
        (word(40), super::fault::from_user(word(32)))
    }
}

/// The current stack pointer (stack headroom checks).
#[inline]
pub fn stack_pointer() -> u64 {
    let sp: u64;
    // SAFETY: reads the stack pointer into a register; no memory is touched.
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) sp, options(nomem, nostack)) };
    sp
}

/// Test builds: whether string instructions run backwards here (`RFLAGS.DF`
/// set), which every gate must clear before Rust runs (issue #405).
#[cfg(lazyos_tests)]
pub fn string_direction_reversed() -> bool {
    use x86_64::registers::rflags::{self, RFlags};
    rflags::read().contains(RFlags::DIRECTION_FLAG)
}

/// Test builds: whether the saved frame at `base` resumes user mode.
///
/// # Safety
/// `base` must be a frame in the saved layout.
#[cfg(lazyos_tests)]
pub unsafe fn frame_user_mode(base: u64) -> bool {
    // SAFETY: the caller's contract.
    unsafe { TrapFrame::saved(base) }.user_mode()
}

/// Test builds: make the saved frame at `base` resume user mode or kernel
/// mode (a user frame made to look like a kernel one, and back): its code
/// segment becomes the user one first frames carry, or the kernel's.
///
/// # Safety
/// `base` must be a frame in the saved layout nobody resumes meanwhile.
#[cfg(lazyos_tests)]
pub unsafe fn set_frame_user_mode(base: u64, user: bool) {
    let segment = if user {
        u64::from(gdt::selectors().user_code)
    } else {
        u64::from(CS::get_reg().0)
    };
    // SAFETY: the caller's contract.
    unsafe { TrapFrame::saved(base) }.set_segment(segment);
}

/// The kernel stack the next trap from user mode on this CPU lands on: the
/// interrupt stack (`TSS.RSP0`) and the `syscall` entry's.
#[inline]
pub fn set_kernel_stack(top: u64) {
    gdt::set_kernel_stack(top);
    super::trap::syscall::set_kernel_stack(top);
}

/// `slot` leaves this CPU: keep the user CPU state that lives in registers
/// the kernel does not save at a trap (floating point, data selectors).
#[inline]
pub fn save_user_state(slot: usize) {
    super::fpu::save(slot);
    super::segs::save(slot);
}

/// `slot` is installed on this CPU: load its data selectors, then its
/// thread pointer `tls` (loading FS resets the base, so the order matters),
/// then, when `with_fp`, its floating-point registers.
#[inline]
pub fn load_user_state(slot: usize, tls: u64, with_fp: bool) {
    super::segs::restore(slot);
    super::tls::set(tls);
    if with_fp {
        super::fpu::restore(slot);
    }
}

/// A new task in `slot` (a fork child or a thread) takes the creator's
/// non-register CPU state from this CPU (its data selectors). Its floating
/// point is inherited separately (`fpu::inherit_live`).
#[inline]
pub fn inherit_cpu_state(slot: usize) {
    super::segs::save(slot);
}

/// `slot` is handed to a new task: it has no saved CPU state of its own yet.
#[inline]
pub fn forget(slot: usize) {
    super::segs::forget(slot);
}

/// `slot`'s task was reaped: nothing of it is held here past that.
#[inline(always)]
pub fn reaped(_slot: usize) {}

/// A buffer copy is about to be placed: x86-64 maps buffers, it makes no
/// copies.
pub fn settle_program(_space: crate::mem::AddressSpace) {}
