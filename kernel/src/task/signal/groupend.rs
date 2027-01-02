//! Ending a whole process: `SIGKILL`, `exit_group`, user faults, the OOM
//! killer and the hardening kill (split out of `control.rs`).
//!
//! One rule decides where a thread may be finished (audit H5): only at a user
//! frame, where it holds nothing of the kernel's. Everything else is woken to
//! unwind and dies at its syscall return.

use super::*;
use crate::mem::AddressSpace;

/// Kill the process `aspace` (Linux's group exit), the way `SIGKILL` does.
///
/// A task can only be ended where it stands when its saved frame is a user
/// frame: it holds nothing of the kernel's. A task parked *inside* the kernel
/// (blocked in a syscall, stopped in a delivery boundary, or runnable mid-call)
/// may hold a lock or a request slot (an ext2 volume's gate, a block
/// provider's request), and marking it `Done` would leak them forever: it
/// never runs again to release them. Such a task gets `SIGKILL` pending
/// (which no mask holds back), is woken with [`WakeReason::Interrupted`] if
/// it sleeps, unwinds through its syscall and dies at the syscall return
/// ([`deliver_linux`], `deliver_native`) or in the sweep once its frame is a
/// user frame. The current task is always inside the kernel, so it is left
/// to its own syscall return too.
///
/// Every thread records `status` (or the status of a group exit already in
/// progress). Returns that status.
pub(super) fn kill_process(aspace: AddressSpace, status: u64) -> u64 {
    kill_threads(aspace, status, (129..=128 + 64).contains(&status)).0
}

/// [`kill_process`] with the caller saying whether `status` is a signal death
/// (`128 + signal`, reported by `wait4` as the signal) or an ordinary exit
/// status that merely looks like one (`exit_group(130)`). Also returns how
/// many threads it finished on the spot.
fn kill_threads(aspace: AddressSpace, status: u64, signaled: bool) -> (u64, usize) {
    // The first group exit decides the status and what it means; a later kill
    // (a `SIGKILL` arriving while the threads unwind from `exit_group(0)`)
    // joins it, and must not read the first one's status as a signal.
    let (status, signaled) = with_signals(aspace, |state| {
        state.pending |= bit(SIGKILL);
        // The first kill starts the watchdog's clock; one that follows an
        // exec's de-thread (which started it too) starts it afresh.
        let after_exec = state.exec_by != 0 && state.group_exit.is_none();
        if state.kill_at_ns == 0 || after_exec {
            state.kill_at_ns = crate::arch::time::monotonic_ns().max(1);
            state.slow_reported = false;
        }
        if state.group_exit.is_none() {
            state.group_exit = Some(status);
            state.group_signaled = signaled;
        }
        (state.group_exit.unwrap_or(status), state.group_signaled)
    });
    let me = current();
    let mut parents = SlotList::new();
    let mut parked = SlotList::new();
    let mut ended = 0;
    // Decide and finish under one hold of the table with interrupts off, so a
    // task judged to be in user mode cannot enter the kernel before it ends.
    crate::arch::irq::without(|| {
        let mut tasks = TASKS.lock();
        crate::task::family::note_group_exit(&mut tasks, aspace, status, signaled);
        if let Some(member) = live_thread_of(&tasks, aspace) {
            crate::task::jobs::killed(&mut tasks, member);
        }
        for slot in 1..MAX_TASKS {
            let Some(task) = tasks[slot].as_ref() else {
                continue;
            };
            if task.aspace != aspace || task.state == TaskState::Done {
                continue;
            }
            // `128 + signal` is the status; `wait4` reports the signal itself,
            // for the tasks ended here and for those that end later.
            if signaled && (129..=128 + 64).contains(&status) {
                crate::task::linuxstate::note_term_signal(&mut tasks, slot, (status - 128) as u8);
            }
            if slot == me {
                continue;
            }
            let Some(task) = tasks[slot].as_ref() else {
                continue;
            };
            let blocked = matches!(task.state, TaskState::Blocked { .. });
            if crate::task::oncpu::elsewhere(slot) {
                // Running on another CPU (S8.3c): its saved frame says
                // nothing. Its own CPU's sweep ends it at its boundary (the
                // kill is pending); ask that CPU to look now. One that has
                // just parked there (blocked, not yet switched away) would
                // sleep on with the kill pending: wake it.
                if blocked {
                    parked.push(slot);
                } else {
                    crate::task::kick::nudge(slot);
                }
            // SAFETY: `task.frame` is a parked task's saved frame, read under the task table.
            } else if unsafe { saved_frame(task.frame) }.user_mode() {
                if let Some(parent) = process::finish_locked(&mut tasks, slot, status) {
                    parents.push(parent);
                    ended += 1;
                }
            } else if blocked {
                parked.push(slot);
            }
        }
    });
    for parent in parents.iter() {
        process::after_finish(parent);
    }
    // Any blocked state, a stop (`WaitKind::Signal`) included: the kill ends
    // the stop, and the woken wait sees `Interrupted`.
    for slot in parked.iter() {
        crate::task::wake_stopped_with(slot, WakeReason::Interrupted);
    }
    (status, ended)
}

/// End the whole process `aspace` from inside one of its threads, or from
/// outside: every other thread by [`kill_process`]'s rule (finished where it
/// stands only at a user frame, woken to unwind otherwise), and the current
/// thread, if it belongs to the process, at once. This is the one way a
/// thread group ends other than a signal: `exit_group`, a user fault, the OOM
/// killer and the hardening kill all come here, because a thread parked
/// *inside* the kernel may hold a lock (an ext2 volume's gate) that marking it
/// `Done` would leak forever (audit H5). `signaled` says whether `status` is
/// `128 + signal`. Returns how many threads were finished immediately.
pub fn end_process(aspace: AddressSpace, status: u64, signaled: bool) -> usize {
    let (status, mut ended) = kill_threads(aspace, status, signaled);
    let me = current();
    let mine = me != KERNEL_TASK
        && TASKS.lock()[me]
            .as_ref()
            .is_some_and(|task| task.aspace == aspace && task.state != TaskState::Done);
    if mine && process::finish(me, status) {
        ended += 1;
    }
    ended
}

/// End the current task on a fatal signal and start the group exit for the
/// rest of its process (see [`kill_process`]). Called at a delivery boundary
/// on the way back to user mode, where the current task holds nothing.
pub(super) fn exit_group(aspace: AddressSpace, status: u64) -> ! {
    // A thread another thread's `execve` is ending goes alone: the process
    // lives on in the new image.
    if finish_exec_victim(current(), status) {
        halt_forever()
    }
    let status = kill_process(aspace, status);
    process::finish(current(), status);
    halt_forever()
}

/// End the current task's process for a fault of its own (`status` is
/// `128 + signal`), or, when another thread's `execve` is ending this one,
/// this thread alone: the exec wins, as on Linux, and the process lives on
/// in the new image. Returns how many threads were finished at once.
pub fn terminate_current(status: u64) -> usize {
    let me = current();
    if me == KERNEL_TASK {
        return 0;
    }
    if finish_exec_victim(me, status) {
        return 1;
    }
    match slot_info(me) {
        Some((aspace, _)) => terminate_process(aspace, status),
        None => 0,
    }
}

/// Terminate the process `aspace`, recording `status` for every thread: the
/// fault paths' and the OOM killer's exit ([`end_process`]). `128 + signal`
/// is reported by `wait4` as that signal, and `PROC:EXIT` says the kernel
/// ended it.
pub fn terminate_process(aspace: AddressSpace, status: u64) -> usize {
    let signaled = (129..=128 + 64).contains(&status);
    if signaled {
        crate::task::procexit::note_signal(aspace, (status - 128) as u8, 0);
    }
    end_process(aspace, status, signaled)
}
