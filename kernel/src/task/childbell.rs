//! The child-exit doorbell (docs/performance-plan.md P7.1).
//!
//! A supervisor has two sources of work: requests on its Messenger endpoint
//! and its children's exits. The native `wait` (syscall 7) parks on the
//! child-exit queue and `recv` on the Messenger one, so `init` used to park
//! in `wait` with a 50 ms deadline and then poll its endpoint: every request
//! waited up to 50 ms, and an idle `init` woke 20 times a second. Now a task
//! holds its child-exit doorbell (`ipc::waitset::kernel::Kind::Child`) in a
//! wait set beside its endpoints and is woken by whichever comes first.
//!
//! The doorbell is a hint: woken, the task reaps every finished child it
//! has (`wait` with `WNOHANG` until none is left), so an exit that rang
//! while it was busy is not lost.

use super::TASKS;

/// A child of `parent`'s process finished: ring the child-exit doorbell of
/// every thread of that process that holds one (a child belongs to the
/// process, so any of its threads may be the one waiting). Takes the
/// doorbell, notification and wait-set locks and wakes: call with no lock
/// held (the exit paths call it next to their `CHILD_EXIT` notification).
/// Nothing is locked when no task holds a child-exit doorbell.
pub fn ring(parent: usize) {
    crate::ipc::waitset::kernel::signal_child(parent);
}

/// Whether `slot` and `parent` are threads of one process (the child-exit
/// doorbell object of `ipc::waitset::kernel`). Takes the task table.
pub fn in_same_process(slot: usize, parent: usize) -> bool {
    super::family::same_process(&TASKS.lock(), slot, parent)
}
