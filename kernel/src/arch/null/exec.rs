//! Execution contexts (S7) with no CPU behind them: the first frame of a
//! task, the switch between tasks and the per-task CPU state handed over at
//! a switch.

use super::trap::UserContext;

/// Whether every task runs on a host thread of its own (WebAssembly's Worker
/// per task, docs/arch-abstraction-plan.md 5.2). Then nothing switches
/// contexts: [`switch`] parks the calling thread until its task is picked
/// again, the host schedules the threads, and a preemption point has no
/// task to hand the CPU to. A port to a CPU
/// switches, as x86-64 does.
pub const HOST_THREADS: bool = false;

/// Bytes at the bottom of a kernel stack the backend keeps for itself (a
/// canary): none, a guard page catches an overflow here.
pub const STACK_RESERVED: u64 = 0;

/// Prepare a new kernel stack topping at `top`: nothing to do here.
#[inline(always)]
pub fn arm_stack(_top: u64) {}
/// Bytes a saved frame takes at the top of a fresh kernel stack.
pub const FRAME_BYTES: u64 = 256;

/// A new user program's first context, at `entry` with the stack at
/// `user_sp`. Returns the frame's base, the task's saved context.
///
/// # Safety
///
/// `kstack_top` must top a kernel stack no task runs on.
pub unsafe fn new_context(_kstack_top: u64, _entry: u64, _user_sp: u64) -> u64 {
    unimplemented!()
}

/// A new thread's (or fork child's) first context: its creator's registers,
/// returning 0, with its own stack pointer `user_sp`.
///
/// # Safety
///
/// As [`new_context`].
pub unsafe fn new_thread_context(_kstack_top: u64, _creator: &UserContext, _user_sp: u64) -> u64 {
    unimplemented!()
}

/// A kernel context that enters `entry` with interrupts off.
///
/// # Safety
///
/// As [`new_context`].
pub unsafe fn new_kernel_context(_kstack_top: u64, _entry: u64) -> u64 {
    unimplemented!()
}

/// The user address a parked task resumes at, and whether its outermost
/// frame is a user one at all.
///
/// # Safety
///
/// `kstack_top` must be a live task's other than the running one.
pub unsafe fn outer_user_pc(_kstack_top: u64, _linux_syscall: bool) -> (u64, bool) {
    unimplemented!()
}

/// The current stack pointer.
pub fn stack_pointer() -> u64 {
    unimplemented!()
}

/// Whether string instructions run backwards here (a flag every gate
/// clears); `false` on a CPU without one.
pub fn string_direction_reversed() -> bool {
    false
}

/// Whether the saved frame at `base` resumes user mode.
///
/// # Safety
///
/// `base` must be a frame in the saved layout.
pub unsafe fn frame_user_mode(_base: u64) -> bool {
    unimplemented!()
}

/// Make the saved frame at `base` resume user mode or kernel mode.
///
/// # Safety
///
/// `base` must be a frame in the saved layout nobody resumes meanwhile.
pub unsafe fn set_frame_user_mode(_base: u64, _user: bool) {
    unimplemented!()
}

/// The kernel stack the next trap from user mode on this CPU lands on.
pub fn set_kernel_stack(_top: u64) {
    unimplemented!()
}

/// `slot` leaves this CPU: keep its user CPU state.
pub fn save_user_state(_slot: usize) {
    unimplemented!()
}

/// `slot` is installed on this CPU, with thread pointer `tls`.
pub fn load_user_state(_slot: usize, _tls: u64, _with_fp: bool) {
    unimplemented!()
}

/// A new task in `slot` takes the creator's non-register CPU state.
pub fn inherit_cpu_state(_slot: usize) {
    unimplemented!()
}

/// `slot` is handed to a new task.
pub fn forget(_slot: usize) {
    unimplemented!()
}

/// `slot`'s task was reaped.
#[inline(always)]
pub fn reaped(_slot: usize) {}

/// A buffer copy is about to be placed: no program runs beside the kernel
/// here.
pub fn settle_program(_space: crate::mem::AddressSpace) {}

/// Enter the scheduler from task context; returns when the caller runs
/// again.
#[inline]
pub fn switch() {
    unimplemented!()
}

/// Resume the context saved at `base`, abandoning this stack.
///
/// # Safety
///
/// `base` must be a kernel frame in the saved layout.
pub unsafe fn resume(_base: u64) -> ! {
    loop {}
}
