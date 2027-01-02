//! Stopping a process and letting it go on (`SIGSTOP`, `SIGTSTP`, `SIGCONT`).

use super::*;
use crate::task::jobs;

/// Stop the process `aspace`: park its threads that stand at a user frame as
/// stopped (`WaitKind::Signal`), and the calling thread, which is at a
/// delivery boundary or in the `kill` that stops its own process.
///
/// A thread that is *inside* the kernel is not parked where it stands: it may
/// hold a lock (an ext2 volume's gate) or a request slot across a wait that
/// only a wake with its own deadline or completion ends, and overwriting that
/// wait would freeze every other user of the lock until `SIGCONT` (audit
/// M-T1). Such a thread is woken if it sleeps and stops by itself at its next
/// delivery boundary, where it holds nothing: the stop signal stays pending
/// for the whole process until `SIGCONT` ([`continue_process`]), so every
/// thread finds it there.
///
/// The parent hears of it once every thread has stopped ([`jobs`]): `sig` is what
/// it is told, if the process is not about to stop for another signal already.
///
/// A process being killed is not stopped: that would park the tasks the kill
/// woke to unwind (Linux ignores stops once a group exit began).
pub(super) fn stop_process(aspace: AddressSpace, sig: u8) {
    if with_signals(aspace, |state| state.pending & bit(SIGKILL) != 0) {
        return;
    }
    let me = current();
    let mut inside = SlotList::new();
    let mut member = None;
    // Decide and park under one hold of the table with interrupts off, like
    // `kill_threads`: a thread judged to be in user mode cannot enter the
    // kernel before it is parked.
    crate::arch::irq::without(|| {
        let mut tasks = TASKS.lock();
        for slot in 1..MAX_TASKS {
            let Some(task) = tasks[slot].as_mut() else {
                continue;
            };
            if task.aspace != aspace || task.state == TaskState::Done {
                continue;
            }
            member = Some(slot);
            // Running on another CPU (S8.3c): its saved frame says nothing,
            // so it stops at its boundary like a thread inside the kernel,
            // and its CPU is asked to look now.
            let elsewhere = crate::task::oncpu::elsewhere(slot);
            // SAFETY: `task.frame` is a parked task's saved frame, read under the task table.
            if slot != me && (elsewhere || !unsafe { saved_frame(task.frame) }.user_mode()) {
                if elsewhere {
                    crate::task::kick::nudge(slot);
                }
                inside.push(slot);
                continue;
            }
            task.state = TaskState::Blocked {
                wait: WaitKind::Signal,
                deadline: None,
            };
            task.wake_reason = None;
            crate::task::runq::sync(&tasks, slot);
        }
        if let Some(member) = member {
            jobs::stop(&mut tasks, member, sig);
        }
    });
    // The stop this call carries (`SIGSTOP`, `SIGTSTP`, ...) may be blocked by
    // the thread or pending only in the sender's own set: `SIGSTOP` cannot be
    // masked, so it is the marker that makes the thread stop at its boundary.
    for slot in inside.iter() {
        with_thread(slot, |thread| thread.pending |= bit(SIGSTOP));
        wake_blocked_thread(slot);
    }
    jobs::tell();
}

/// The signals that stop a process.
pub(super) const STOPS: u64 = bit(SIGSTOP) | bit(SIGTSTP) | bit(SIGTTIN) | bit(SIGTTOU);

/// A stop signal is sent: a `SIGCONT` that waits, for the process or a thread of
/// it, is from before the stop and is discarded, like on Linux.
pub(super) fn discard_continue(aspace: AddressSpace) {
    with_signals(aspace, |state| state.pending &= !bit(SIGCONT));
    for slot in threads_of(aspace).iter() {
        with_thread(slot, |thread| thread.pending &= !bit(SIGCONT));
    }
}

/// Resume every task sharing `aspace` that a stop signal parked. Pending stop
/// signals are discarded: a `SIGCONT` cancels them, like Linux.
pub(super) fn continue_process(aspace: AddressSpace) {
    with_signals(aspace, |state| {
        state.pending &= !STOPS;
        state.stop_sent = false;
    });
    let mut stopped = SlotList::new();
    let mut threads = SlotList::new();
    {
        let mut tasks = TASKS.lock();
        for slot in 1..MAX_TASKS {
            let Some(task) = tasks[slot].as_ref().filter(|task| task.aspace == aspace) else {
                continue;
            };
            threads.push(slot);
            if matches!(
                task.state,
                TaskState::Blocked {
                    wait: WaitKind::Signal,
                    ..
                }
            ) {
                stopped.push(slot);
            }
        }
        if let Some(member) = threads.iter().next() {
            jobs::resume(&mut tasks, member);
        }
    }
    for slot in threads.iter() {
        with_thread(slot, |thread| thread.pending &= !STOPS);
    }
    for slot in stopped.iter() {
        crate::task::wake_stopped_with(slot, WakeReason::Woken);
    }
    jobs::tell();
}

/// Whether a wait that `Interrupted` woke the calling thread from must end, for
/// the calls that a stop does not end on Linux (`nanosleep`, `poll`, `select`,
/// `futex`): they go on where they were when the process does, with the deadline
/// they had. The thread stops here, inside its call, so it may hold nothing.
pub fn ends_sleep() -> bool {
    let slot = current();
    let Some((aspace, _)) = slot_info(slot) else {
        return true;
    };
    while let Some((sig, Disposition::Default)) = next_deliverable(aspace, slot) {
        if default_action(sig) != DefaultAction::Stop {
            break;
        }
        stop_process(aspace, sig);
        wait_continued();
    }
    wait_interrupted(slot)
}
