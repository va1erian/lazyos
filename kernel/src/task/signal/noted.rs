//! Signals a thread carries back to user mode undelivered, and the system
//! call that must act on them first.
//!
//! A signal is delivered at a syscall's return, by the timer sweep, or when
//! the scheduler resumes a user frame. One can still slip past all three. A
//! gate's last step is a preemption point (`task::preempt`), after the
//! syscall's delivery, and an interrupt taken in user mode has nothing but
//! that step: a thread switched out there has a *kernel* frame saved, which
//! the sweep and [`deliver_on_resume`](super::deliver_on_resume) must leave
//! alone. A signal sent meanwhile stays pending while the thread runs on in
//! user mode, as does one sent to a thread running on another CPU.
//!
//! For a thread that keeps computing that costs a tick at most: the next one
//! finds it in user mode. For one that makes a system call it was fatal. A
//! `futex` wait went to sleep with the signal pending, and only the handler
//! would have ended the wait; a `rt_sigprocmask` (every exiting thread's
//! first step) blocked the signal for good. Nothing wakes a thread for a
//! signal it was already sent, so the program stopped.
//!
//! So the sender notes the thread it chose, and the thread's next call acts
//! on its signals before it does anything else, as if they had arrived one
//! instruction earlier. The note is only a hint that keeps the check off
//! every other call: one atomic load. A stale one costs a look.

use super::*;
use crate::task::slotmask::SlotMask;

/// Threads that were sent a signal since they last acted on all of theirs.
static NOTED: SlotMask = SlotMask::new();

/// `slot` was chosen to take a signal, or has a stop to act on.
pub(super) fn note(slot: usize) {
    NOTED.set(slot);
}

/// `slot` is about to act on everything it can take: whatever is sent from
/// here on notes it again.
pub(super) fn begin_delivery(slot: usize) {
    if NOTED.contains(slot) {
        NOTED.clear(slot);
    }
}

/// At a Linux syscall's entry, before call `nr` does anything: deliver the
/// signals the caller brought along. When a handler was entered, returns
/// what the gate must return with; the call itself did not run and is issued
/// again, whatever the handler's flags, once the handler returns.
pub fn deliver_before_call(nr: u64) -> Option<u64> {
    if !NOTED.contains(current()) {
        return None;
    }
    let (slot, aspace) = linux_caller()?;
    begin_delivery(slot);
    let mut regs: Option<UserContext> = None;
    deliver_all(aspace, slot, |sig, disposition, _| {
        let frame = regs.get_or_insert_with(|| {
            let mut frame = crate::arch::trap::syscall::context(nr);
            rewind_unhandled(&mut frame, nr);
            frame
        });
        apply_action(aspace, slot, sig, disposition, frame);
    });
    let regs = regs?;
    crate::arch::trap::syscall::set_context(&regs);
    Some(regs.ret())
}

/// [`deliver_before_call`] for the native gate, which can end or stop a
/// thread but not enter a handler: one that waits for a Linux program's
/// handler keeps its note for the next Linux call.
pub fn deliver_native_before_call() {
    let slot = current();
    if slot == KERNEL_TASK || !NOTED.contains(slot) {
        return;
    }
    begin_delivery(slot);
    deliver_native();
    if slot_info(slot).is_some_and(|(aspace, _)| sweep::has_deliverable(aspace, slot)) {
        note(slot);
    }
}
