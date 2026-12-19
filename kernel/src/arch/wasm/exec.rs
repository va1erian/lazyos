//! Execution contexts (S7) on WebAssembly: a task's frame is its context in
//! kernel memory (`trap::Frame`), and nothing switches between them.
//!
//! WebAssembly gives no access to the stack or the program counter, so the
//! kernel cannot save one task and resume another on a thread. Each task
//! runs on a host thread of its own (`threads`): [`switch`] runs the
//! scheduler, hands the CPU to the Worker of the task it picked, and parks
//! the calling thread until its task is picked again
//! (docs/arch-abstraction-plan.md 5.2).

use super::trap::{frame_at, Frame, UserContext};
use core::sync::atomic::{AtomicU64, Ordering};

/// Whether the host schedules the tasks, each on a thread of its own, so a
/// preemption point has no task to hand this CPU to: not on this backend.
/// Each task has a Worker, but one runs at a time and the kernel's
/// scheduler picks which ([`switch`] hands the CPU over, `threads`), so to
/// the neutral kernel a switch is a switch, as on a PC. Section 5.2's
/// Workers that run in parallel, which the host schedules, would make it
/// true.
pub const HOST_THREADS: bool = false;

/// Bytes at the bottom of a kernel stack the backend keeps for itself: the
/// overflow canary (`stack.rs`).
pub const STACK_RESERVED: u64 = super::stack::CANARY_BYTES;

/// Prepare a new kernel stack topping at `top` (`KSTACK_SIZE` bytes, from
/// `task::kstack`): write its overflow canary before anything runs on it.
pub fn arm_stack(top: u64) {
    super::stack::arm(top);
}
/// Bytes a saved frame takes at the top of a fresh kernel stack.
pub const FRAME_BYTES: u64 = 256;

/// Write `frame` at the top of the stack that tops at `kstack_top`.
///
/// # Safety
///
/// `kstack_top` must top a kernel stack no task runs on, at least
/// [`FRAME_BYTES`] deep.
unsafe fn place(kstack_top: u64, frame: Frame) -> u64 {
    let base = kstack_top - FRAME_BYTES;
    // SAFETY: the caller's contract: the frame's bytes are that stack's.
    unsafe { frame_at(base).write(frame) };
    base
}

/// A new user program's first context, at `entry` with the stack at
/// `user_sp`. Returns the frame's base, the task's saved context.
///
/// # Safety
///
/// As [`place`].
pub unsafe fn new_context(kstack_top: u64, entry: u64, user_sp: u64) -> u64 {
    let mut ctx = UserContext::default();
    ctx.set_pc(entry);
    ctx.set_sp(user_sp);
    let frame = Frame {
        ctx,
        user: 1,
        error: 0,
        fresh: 1,
    };
    // SAFETY: the caller's contract.
    unsafe { place(kstack_top, frame) }
}

/// A new thread's (or fork child's) first context: its creator's words,
/// returning 0, with its own stack pointer `user_sp`.
///
/// # Safety
///
/// As [`place`].
pub unsafe fn new_thread_context(kstack_top: u64, creator: &UserContext, user_sp: u64) -> u64 {
    let mut ctx = *creator;
    ctx.set_ret(0);
    ctx.set_sp(user_sp);
    let frame = Frame {
        ctx,
        user: 1,
        error: 0,
        fresh: 1,
    };
    // SAFETY: the caller's contract.
    unsafe { place(kstack_top, frame) }
}

/// A kernel context that enters `entry`, its stack just below the frame.
///
/// # Safety
///
/// As [`place`].
pub unsafe fn new_kernel_context(kstack_top: u64, entry: u64) -> u64 {
    let base = kstack_top - FRAME_BYTES;
    let mut ctx = UserContext::default();
    ctx.set_pc(entry);
    ctx.set_sp(base);
    // SAFETY: the caller's contract.
    unsafe {
        place(
            kstack_top,
            Frame {
                ctx,
                user: 0,
                error: 0,
                fresh: 1,
            },
        )
    }
}

/// The user place a parked task resumes at, and whether its outermost
/// frame is a user one at all.
///
/// # Safety
///
/// `kstack_top` must be a live task's other than the running one.
pub unsafe fn outer_user_pc(kstack_top: u64, _linux_syscall: bool) -> (u64, bool) {
    // SAFETY: the caller's contract: a frame tops that stack.
    let frame = unsafe { frame_at(kstack_top - FRAME_BYTES).read() };
    (frame.ctx.pc(), frame.user != 0)
}

/// The current stack pointer: the address of a local on it.
#[inline(never)]
pub fn stack_pointer() -> u64 {
    let marker = 0u8;
    core::ptr::addr_of!(marker) as usize as u64
}

/// No string instructions, no direction flag.
pub fn string_direction_reversed() -> bool {
    false
}

/// Whether the saved frame at `base` resumes user mode.
///
/// # Safety
///
/// `base` must be a frame in the saved layout.
pub unsafe fn frame_user_mode(base: u64) -> bool {
    // SAFETY: the caller's contract.
    unsafe { frame_at(base).read() }.user != 0
}

/// Make the saved frame at `base` resume user mode or kernel mode.
///
/// # Safety
///
/// `base` must be a frame in the saved layout nobody resumes meanwhile.
pub unsafe fn set_frame_user_mode(base: u64, user: bool) {
    // SAFETY: the caller's contract.
    unsafe { (*frame_at(base)).user = u64::from(user) };
}

/// The kernel stack the next syscall from user mode lands on.
static KERNEL_STACK: AtomicU64 = AtomicU64::new(0);

/// The kernel stack the next syscall from user mode on this CPU uses.
pub fn set_kernel_stack(top: u64) {
    KERNEL_STACK.store(top, Ordering::Relaxed);
}

/// The kernel stack a syscall from user mode lands on now (`program`).
pub(super) fn kernel_stack() -> u64 {
    KERNEL_STACK.load(Ordering::Relaxed)
}

/// `slot` leaves this CPU: its user state lives in its own Worker.
pub fn save_user_state(_slot: usize) {}

/// `slot` is installed on this CPU, with thread pointer `tls`.
pub fn load_user_state(_slot: usize, tls: u64, _with_fp: bool) {
    super::tls::set(tls);
}

/// A new task takes nothing from its creator's CPU state here.
pub fn inherit_cpu_state(_slot: usize) {}

/// `slot` is handed to a new task: the Worker its last task left parked
/// is retired (`threads::retire`).
pub fn forget(slot: usize) {
    super::threads::retire(slot);
}

/// `slot`'s task was reaped: the Worker it left parked is retired now, not
/// when the slot is next handed out, so its program's memory (up to 256 MiB,
/// on a Worker that ended inside a call) goes when its quota does.
pub fn reaped(slot: usize) {
    super::threads::retire(slot);
}

/// A buffer copy is about to be placed in `space`, the caller's program's
/// memory: wait until no thread of the program runs its code off the CPU
/// (`preempt::settle`).
pub fn settle_program(space: crate::mem::AddressSpace) {
    super::preempt::settle(space);
}

/// `slot` is a new thread of the program on `space`, the caller's, started
/// but not yet run (`wasi.thread-spawn`): record it as that program's
/// now, so the deadline timer counts it among its siblings from the start
/// (`preempt::overrun`, a creator that overruns before its thread first
/// ran is taken, not ended), and a handoff to it keeps the program's
/// copies in their shared memory as one to any of its threads does.
pub fn adopt_thread(slot: usize, space: crate::mem::AddressSpace) {
    super::threads::set_program(slot, space);
}

/// Whether `slot` still records a program memory (its program word), for
/// the suite: never once its task was reaped.
#[cfg(lazyos_tests)]
pub fn program_recorded(slot: usize) -> bool {
    super::threads::program_of(slot).is_some()
}

/// Whether `slot` still has a Worker (or a program on one) held for it.
#[cfg(lazyos_tests)]
pub fn worker_held(slot: usize) -> bool {
    super::threads::holds(slot)
}

/// Enter the scheduler from task context: another task's Worker may run,
/// and this returns when the caller is picked again, its mask as it was.
#[inline]
pub fn switch() {
    super::gates::yield_gate();
}

/// Resume the context saved at `base`, abandoning this stack: there is no
/// stack to abandon on WebAssembly.
///
/// # Safety
///
/// `base` must be a kernel frame in the saved layout.
pub unsafe fn resume(_base: u64) -> ! {
    panic!("exec::resume: a WebAssembly thread cannot change stacks");
}
