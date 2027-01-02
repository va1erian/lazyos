//! Sending, terminating, stopping and continuing processes.

use super::*;
use crate::mem::AddressSpace;

/// Who a signal is aimed at, and so which pending set it waits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    /// The process `target` belongs to (`kill`, `SIGCHLD`, the terminal): the
    /// shared set, taken by one thread that does not block it.
    Process,
    /// The thread `target` and no other (`tkill`/`tgkill`, `SIGPIPE`): its own
    /// set, taken by that thread alone, whatever its siblings block.
    Thread,
}

/// Queue `sig` for the process of `target` and, for actionable signals, wake
/// one blocked thread that may take it so the event reaches a syscall
/// boundary. Uncatchable signals act immediately.
pub fn send_to_slot(
    caller: usize,
    target: usize,
    sig: u8,
    info: SigInfo,
) -> Result<(), SignalError> {
    send_checked(caller, target, sig, info, None, Scope::Process)
}

/// Queue `sig` for thread `target` alone (`tkill`/`tgkill`, a `SIGPIPE`): it is
/// delivered on that thread and wakes that thread, no other.
pub fn send_to_thread(
    caller: usize,
    target: usize,
    sig: u8,
    info: SigInfo,
) -> Result<(), SignalError> {
    send_checked(caller, target, sig, info, None, Scope::Thread)
}

/// An interval or POSIX timer's expiry (`task::itimer`), or a message queue's
/// notice (`ipc::mqueue`): `sig` for the
/// process of `target`, or for the thread `target` alone when
/// `thread_directed`. The timer is its own sender, so no credential check
/// applies; a signal that is ignored or blocked is handled by the usual
/// rules. `SIGKILL` and `SIGSTOP` are refused when a timer is created, never
/// reached here. An `mq_notify` is sent the same way, for the same reason:
/// its process asked for it.
pub fn send_timer(target: usize, sig: u8, info: SigInfo, thread_directed: bool) {
    let scope = if thread_directed {
        Scope::Thread
    } else {
        Scope::Process
    };
    let _ = send_checked(KERNEL_TASK, target, sig, info, None, scope);
}

/// What a timer's expiry should do with its signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerGate {
    /// Queue it.
    Send,
    /// The same signal is already pending for the target: a second one would
    /// merge into it, so the expiry only counts as an overrun.
    Pending,
    /// Ignored (or the process is gone): nothing to queue.
    Ignored,
}

/// Decide, cheaply and without allocating, whether a timer's `sig` for
/// `target` (a thread of process `aspace`) needs the full send path. A flood
/// of expiries of a blocked or ignored signal must not walk the task table
/// each time.
pub fn timer_gate(
    aspace: AddressSpace,
    target: usize,
    sig: u8,
    thread_directed: bool,
) -> TimerGate {
    if sig == 0 || sig as usize >= NSIG {
        return TimerGate::Ignored;
    }
    peek(|procs, threads| {
        let Some(state) = procs.iter().find(|state| state.aspace == aspace) else {
            return TimerGate::Ignored;
        };
        if ignores(state.actions[sig as usize], sig) && !threads[target].holds(sig) {
            return TimerGate::Ignored;
        }
        let pending = if thread_directed {
            threads[target].pending
        } else {
            state.pending
        };
        if pending & bit(sig) != 0 {
            TimerGate::Pending
        } else {
            TimerGate::Send
        }
    })
}

/// The process group and session a terminal's signal is meant for. The
/// kernel sends it past every credential check, so the target is re-checked
/// at delivery: a slot whose task left the group or session, or that a new
/// address space took over since the group was looked up, does not get it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expect {
    pub pgid: usize,
    pub sid: usize,
}

/// [`send_to_slot`] / [`send_to_thread`] (by `scope`), refusing
/// (`NoSuchProcess`) a target that no longer matches `expect`. The match is
/// taken under the task-table lock together with the address space the signal
/// is then queued on, so the identity checked is the identity signalled.
pub(super) fn send_checked(
    caller: usize,
    mut target: usize,
    sig: u8,
    info: SigInfo,
    expect: Option<Expect>,
    scope: Scope,
) -> Result<(), SignalError> {
    if sig as usize >= NSIG {
        return Err(SignalError::Invalid);
    }
    let Some((aspace, _)) = slot_info(target) else {
        return Err(SignalError::NoSuchProcess);
    };
    // Every sender funnels through here, so this is the one permission gate
    // (issue #230). `sig == 0` probes existence *and* permission, like Linux.
    if !send::may_signal(caller, target, sig) {
        return Err(SignalError::NotPermitted);
    }
    if sig == 0 {
        return Ok(());
    }
    // A signal to a zombie is dropped, like Linux. A process-directed one
    // aimed at an exited thread (the group leader may leave first) goes to a
    // live thread of the same process instead.
    {
        let tasks = TASKS.lock();
        let task = tasks[target].as_ref();
        if let Some(expect) = expect {
            let same = task.is_some_and(|task| {
                task.pgid == expect.pgid && task.sid == expect.sid && task.aspace == aspace
            });
            if !same {
                return Err(SignalError::NoSuchProcess);
            }
        }
        if task.is_some_and(|task| task.state == TaskState::Done) {
            let sibling = (scope == Scope::Process)
                .then(|| live_thread_of(&tasks, aspace))
                .flatten();
            match sibling {
                Some(sibling) => target = sibling,
                None => return Ok(()),
            }
        }
    }
    let info = SigInfo {
        // A timer's `si_tid` is its id, 0 included.
        // A timer's `si_tid` is its id, 0 included, and a kernel-raised
        // `SI_KERNEL` signal has no sending process.
        pid: if info.pid == 0 && info.code != SI_TIMER && info.code != SI_KERNEL {
            caller
        } else {
            info.pid
        },
        ..info
    };

    // Who it is from, for the log: what a program says of itself is not asked.
    let by = match (caller, info.code) {
        (KERNEL_TASK, SI_TIMER) => 0,
        (KERNEL_TASK, _) => tgid_of(info.pid),
        _ => tgid_of(caller),
    };
    let disposition = with_signals(aspace, |state| state.actions[sig as usize]);
    let mut does_nothing = ignores(disposition, sig);
    match sig {
        SIGKILL => {
            crate::task::procexit::note_signal(aspace, sig, by);
            kill_process(aspace, 128 + sig as u64);
            return Ok(());
        }
        SIGSTOP => {
            // Pending for the process until `SIGCONT`: threads inside the
            // kernel stop at their next delivery boundary (`stop_process`).
            with_signals(aspace, |state| state.pending |= bit(SIGSTOP));
            stop_process(aspace);
            return Ok(());
        }
        SIGCONT => {
            continue_process(aspace);
            // The resume always happens; a *caught* `SIGCONT` then also runs
            // its handler, which is why the default case stops here.
            does_nothing = !matches!(disposition, Disposition::Handler { .. });
        }
        _ => {}
    }

    let taker = match scope {
        Scope::Thread => with_thread(target, |thread| thread.takes(sig)).then_some(target),
        Scope::Process => eligible_thread(aspace, target, sig),
    };
    if let Some(waiter) = taker {
        if with_thread(waiter, |thread| thread.hand(sig, info)) {
            // It has the signal, whatever that would have done.
            wake_blocked_thread(waiter);
            return Ok(());
        }
    }
    // One that does nothing is over where a thread lets it through. Where all
    // block it, it is kept: one may take it, or the process stop ignoring it.
    // `SIGCHLD` is recorded even under its default-ignore disposition: it is
    // the observable child-exit event, and `wait4` keeps using its own queue.
    if does_nothing && sig != SIGCHLD && taker.is_some() {
        return Ok(());
    }

    // A default term/core signal will end the process (`PROC:EXIT by=`).
    if disposition == Disposition::Default
        && matches!(
            default_action(sig),
            DefaultAction::Term | DefaultAction::Core
        )
    {
        crate::task::procexit::note_signal(aspace, sig, by);
    }
    // The kernel may send in interrupt context, but a message queue's notice
    // comes from a call that sends a message.
    let may_grow = caller != KERNEL_TASK || info.code == SI_MESGQ;
    queue(aspace, target, sig, info, scope, may_grow)?;
    let Some(taker) = taker else {
        // Queued, but every thread that could take it blocks it for now.
        return Ok(());
    };
    let stop_default =
        disposition == Disposition::Default && default_action(sig) == DefaultAction::Stop;
    if stop_default {
        stop_process(aspace);
        return Ok(());
    }
    // Only a handler (or a term/core default) can run user code, so only those
    // interrupt a blocking syscall. `SIGCHLD` with default ignore stays quiet.
    if !does_nothing {
        wake_blocked_thread(taker);
    }
    Ok(())
}

/// A live task of address space `aspace`, if any thread of it still runs.
fn live_thread_of(tasks: &[Option<Task>; MAX_TASKS], aspace: AddressSpace) -> Option<usize> {
    (1..MAX_TASKS).find(|&slot| {
        tasks[slot]
            .as_ref()
            .is_some_and(|task| task.aspace == aspace && task.state != TaskState::Done)
    })
}

/// Put `sig` in the pending set `scope` names. [`SignalError::Full`] when it does
/// not fit, which the sender of a `kill` is not told, as on Linux. Only where it
/// `may_grow` does the process's list do so ([`put`]).
fn queue(
    aspace: AddressSpace,
    target: usize,
    sig: u8,
    info: SigInfo,
    scope: Scope,
    may_grow: bool,
) -> Result<(), SignalError> {
    let put = || {
        with_both(aspace, target, |state, thread| {
            let thread = (scope == Scope::Thread).then_some(thread);
            put(state, thread, sig, info, may_grow)
        })
    };
    if put() {
        return Ok(());
    }
    // What was sent to threads that ended meanwhile makes room.
    let threads = threads_of(aspace);
    with_process(aspace, |state, all| {
        drop_dead(state, |of| {
            threads.iter().any(|slot| all[slot].generation == of)
        })
    });
    if put() || info.code == SI_USER {
        return Ok(());
    }
    Err(SignalError::Full)
}

/// The thread a process-directed `sig` should go to: `preferred` if it is live
/// and takes `sig` (does not block it, or waits for it), else a live thread of
/// the process that waits for it, else the lowest that does not block it
/// (Linux's `complete_signal` also tries the target thread first). `None` when
/// all block it: it waits in the shared set until one unblocks or takes it.
fn eligible_thread(aspace: AddressSpace, preferred: usize, sig: u8) -> Option<usize> {
    let mut slots = SlotList::new();
    let preferred_live;
    {
        let tasks = TASKS.lock();
        let live = |slot: usize| {
            tasks[slot]
                .as_ref()
                .is_some_and(|task| task.aspace == aspace && task.state != TaskState::Done)
        };
        preferred_live = live(preferred);
        for slot in 1..MAX_TASKS {
            if slot != preferred && live(slot) {
                slots.push(slot);
            }
        }
    }
    peek(|_, threads| {
        if preferred_live && threads[preferred].takes(sig) {
            return Some(preferred);
        }
        let waits = |&slot: &usize| threads[slot].awaits(sig);
        let others = || slots.iter();
        others()
            .find(waits)
            .or_else(|| others().find(|&slot| threads[slot].takes(sig)))
    })
}

/// Interrupt `slot` if it is parked in a blocking call, so the call returns
/// `EINTR` at a point where the signal can be delivered on that thread. A
/// thread parked as stopped stays parked until `SIGCONT`; every other queue is
/// fine to wake directly because the waiter re-reads its state through
/// `take_wake_reason`.
pub(super) fn wake_blocked_thread(slot: usize) {
    let parked = TASKS.lock()[slot].as_ref().is_some_and(
        |task| matches!(task.state, TaskState::Blocked { wait, .. } if wait != WaitKind::Signal),
    );
    if parked {
        wake_task_with(slot, WakeReason::Interrupted);
    }
}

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
/// A process being killed is not stopped: that would park the tasks the kill
/// woke to unwind (Linux ignores stops once a group exit began).
pub(super) fn stop_process(aspace: AddressSpace) {
    if with_signals(aspace, |state| state.pending & bit(SIGKILL) != 0) {
        return;
    }
    let me = current();
    let mut inside = SlotList::new();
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
    });
    // The stop this call carries (`SIGSTOP`, `SIGTSTP`, ...) may be blocked by
    // the thread or pending only in the sender's own set: `SIGSTOP` cannot be
    // masked, so it is the marker that makes the thread stop at its boundary.
    for slot in inside.iter() {
        with_thread(slot, |thread| thread.pending |= bit(SIGSTOP));
        wake_blocked_thread(slot);
    }
}

/// Resume every task sharing `aspace` that a stop signal parked. Pending stop
/// signals are discarded: a `SIGCONT` cancels them, like Linux.
pub(super) fn continue_process(aspace: AddressSpace) {
    const STOPS: u64 = bit(SIGSTOP) | bit(SIGTSTP) | bit(SIGTTIN) | bit(SIGTTOU) | bit(SIGCONT);
    with_signals(aspace, |state| state.pending &= !STOPS);
    let mut stopped = SlotList::new();
    let mut threads = SlotList::new();
    {
        let tasks = TASKS.lock();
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
    }
    for slot in threads.iter() {
        with_thread(slot, |thread| thread.pending &= !STOPS);
    }
    for slot in stopped.iter() {
        crate::task::wake_stopped_with(slot, WakeReason::Woken);
    }
}

/// Queue `SIGCHLD` for a parent and wake it only if it asked for the signal
/// (installed a handler). The pending bit is always recorded so the event is
/// observable, but a default-disposition parent is not interrupted: `wait4` is
/// notified by its own wait queue instead.
pub fn post_sigchld(parent: usize) {
    if parent == 0 || parent == KERNEL_TASK {
        return;
    }
    let _ = send_to_slot(KERNEL_TASK, parent, SIGCHLD, SigInfo::kernel());
}
