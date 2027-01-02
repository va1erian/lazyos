//! Delivery on the way out of a native (`int 0x80`) syscall.
//!
//! Native programs install no handlers, so the only signals that can act on
//! one are the default actions, and before this boundary existed only the
//! timer sweep applied them -- and only to a task it caught *in user mode*. A
//! native service parked in a blocking syscall (a Messenger `recv`, `wait`) is
//! woken by a `SIGTERM`, returns to user mode for a few instructions and
//! re-enters the kernel, so the tick almost never found it there and the
//! signal stayed pending forever: `init`'s orderly shutdown (docs/shutdown.md)
//! had to `SIGKILL` every service. Checking at the syscall return, as the
//! Linux path does, ends it there.
//!
//! The same holds for a Linux program's native calls: the desktop's xui apps
//! are static musl programs that reach Messenger through `int 0x80`, whose
//! return never runs `deliver_linux`. A default-fatal signal (no handler) ends
//! them here too; a signal with a handler is left to the Linux path.

use super::*;

/// The default-fatal signal (term or core) pending and unblocked for native
/// task `slot`: the one its return to user mode must end it with. Pending
/// signals whose action is to do nothing (ignored, or a default ignore or
/// continue) are consumed on the way; a stop default is left for the
/// scheduler. For a Linux task the same holds for its native (`int 0x80`)
/// calls: a handler stops the scan (it runs through [`deliver_linux`] on a
/// Linux syscall's return), a default-fatal signal ends the task here.
pub fn native_fatal_pending(slot: usize) -> Option<u8> {
    let (aspace, _) = slot_info(slot)?;
    while let Some((sig, disposition)) = next_deliverable(aspace, slot) {
        match (disposition, default_action(sig)) {
            (Disposition::Default, DefaultAction::Term | DefaultAction::Core) => {
                return Some(sig);
            }
            (Disposition::Ignore, _)
            | (Disposition::Default, DefaultAction::Ignore | DefaultAction::Cont) => {
                clear_pending(aspace, slot, sig);
            }
            // A stop, or a handler a native task cannot have installed: the
            // scheduler's sweep owns those.
            _ => return None,
        }
    }
    None
}

/// Whether a kernel wait of task `slot` must stop parking and return so the
/// task reaches the syscall return that ends it: a kill is pending, or a
/// default-fatal signal ([`native_fatal_pending`]) that its return would act
/// on. A wait that holds nothing of the kernel's (a provider daemon's wait
/// for its next request) checks this before it parks again after an
/// `Interrupted` wake: a `SIGTERM` wakes the sleeper but is not a kill, so
/// checking [`killed`](super::killed) alone re-parked the task until its
/// own deadline and let it take a request it was about to die with.
pub fn must_unwind(slot: usize) -> bool {
    slot != KERNEL_TASK && (super::killed(slot) || native_fatal_pending(slot).is_some())
}

/// Whether the **current** task is being killed: a loop that can last in
/// kernel context calls this and unwinds when it holds nothing, so the task
/// reaches the syscall return that ends it. A runnable thread with a kernel
/// frame is not ended by `SIGKILL` itself ([`kill_process`](super::kill_process)),
/// so a kernel loop that never looked would keep its process alive for as
/// long as it spins (issue #858). Cheap: a task-table slot lookup and a scan
/// of the (short) process list.
pub fn fatal_pending() -> bool {
    must_unwind(current())
}

/// End the current native task if a default-fatal signal is pending, like
/// the timer sweep would have; returns otherwise. Called by the native
/// syscall gate after every call.
pub fn deliver_native() {
    let slot = current();
    if slot == KERNEL_TASK {
        return;
    }
    let Some((aspace, _)) = slot_info(slot) else {
        return;
    };
    loop {
        if let Some(sig) = native_fatal_pending(slot) {
            exit_group(aspace, 128 + sig as u64);
        }
        // A default stop is acted on here too, as `deliver_linux` does: a
        // native service (or an xui app idle in `recv`) whose boundary is this
        // gate would otherwise keep serving through `kill -STOP` (the sweep
        // only stops it if it catches it in user mode). `stop_process` leaves
        // the stop pending for the process and parks this thread; a `SIGKILL`
        // while stopped ends it on the next turn of the loop.
        match next_deliverable(aspace, slot) {
            Some((sig, Disposition::Default)) if default_action(sig) == DefaultAction::Stop => {
                stop_process(aspace, sig);
                wait_continued();
            }
            _ => return,
        }
    }
}
