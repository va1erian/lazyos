//! Execution contexts (S7) on WebAssembly: a task's frame is its context in
//! kernel memory (`trap::Frame`), and nothing switches between them.
//!
//! WebAssembly gives no access to the stack or the program counter, so the
//! kernel cannot save one task and resume another on a thread. Each task
//! runs on a host thread of its own ([`HOST_THREADS`]); the scheduler keeps
//! its accounting, and [`switch`] would park the calling thread until its
//! task is picked again. WA1b runs the kernel on one Worker and no program,
//! so nothing parks yet: a switch there is a bug of the caller, and stops
//! the kernel with a message rather than hanging (docs/arch-abstraction-plan.md
//! 5.2).

use super::trap::{frame_at, Frame, UserContext};
use core::sync::atomic::{AtomicU64, Ordering};

/// Every task runs on a host thread of its own (a Worker): nothing
/// switches contexts, and a preemption point has no task to hand to.
pub const HOST_THREADS: bool = true;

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

/// `slot` leaves this CPU: its user state lives in its own Worker.
pub fn save_user_state(_slot: usize) {}

/// `slot` is installed on this CPU, with thread pointer `tls`.
pub fn load_user_state(_slot: usize, tls: u64, _with_fp: bool) {
    super::tls::set(tls);
}

/// A new task takes nothing from its creator's CPU state here.
pub fn inherit_cpu_state(_slot: usize) {}

/// `slot` is handed to a new task.
pub fn forget(_slot: usize) {}

/// Enter the scheduler from task context. With a host thread per task this
/// parks the thread until its task is picked again; WA1b has one thread and
/// no other task's thread to run, so reaching it is a bug.
#[inline]
pub fn switch() {
    panic!("exec::switch: no host thread to park on (one Worker, WA1b)");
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
