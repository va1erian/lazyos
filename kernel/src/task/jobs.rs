//! What a parent is told of its children: that one has ended, stopped or gone on
//! (`SIGCHLD`, `wait4`, `waitid`, `WaitChild` of `os.lazy.process.v1`).
//!
//! A process counts as stopped when its last thread has stopped: a thread inside
//! the kernel does so only at its next delivery boundary
//! ([`signal::ends_sleep`], `signal/stop.rs`). The state is the process's, so it
//! is kept on its leader, and changes under the task table's lock. That may be
//! in the scheduler, so who is told is only noted there ([`UNTOLD`]), and
//! [`tell`] does it once the table is free.

use super::cputime::{self, Spent};
use super::family::{is_child_of, leader_of, members, reapable, same_process};
use super::signal::{self, DefaultAction, SigInfo, SIGCONT};
use super::slotmask::SlotMask;
use super::wait::CHILD_EXIT;
use super::{
    current, peek_child_filtered, reap_child_filtered, ChildFilter, Task, TaskState, WaitKind,
    WakeReason, KERNEL_TASK, MAX_TASKS, TASKS,
};
use crate::arch::time::monotonic_ns;
use crate::ipc::credentials::{self, Whose};

/// What became of a child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// It ended, with this status.
    Exited(u8),
    /// This signal ended it.
    Killed(u8),
    /// This signal stopped it.
    Stopped(u8),
    /// `SIGCONT` let it go on.
    Continued,
}

impl Change {
    /// How a task that left `status` ended; `signal` is the one that did it, or 0.
    fn ending(status: u64, signal: u8) -> Self {
        match signal {
            0 => Change::Exited(status as u8),
            signal => Change::Killed(signal),
        }
    }

    /// The `si_code` of its `SIGCHLD`, and its `si_status`.
    pub fn child_code(self) -> (i32, u8) {
        const CLD_EXITED: i32 = 1;
        const CLD_KILLED: i32 = 2;
        const CLD_DUMPED: i32 = 3;
        const CLD_STOPPED: i32 = 5;
        const CLD_CONTINUED: i32 = 6;
        match self {
            Change::Exited(status) => (CLD_EXITED, status),
            Change::Killed(signal) if dumps_core(signal) => (CLD_DUMPED, signal),
            Change::Killed(signal) => (CLD_KILLED, signal),
            Change::Stopped(signal) => (CLD_STOPPED, signal),
            Change::Continued => (CLD_CONTINUED, SIGCONT),
        }
    }

    /// The `wstatus` word of `wait4`.
    pub fn wait_status(self) -> u32 {
        match self {
            Change::Exited(status) => u32::from(status) << 8,
            Change::Killed(signal) => u32::from(signal) | if dumps_core(signal) { 0x80 } else { 0 },
            Change::Stopped(signal) => u32::from(signal) << 8 | 0x7f,
            Change::Continued => 0xffff,
        }
    }
}

fn dumps_core(signal: u8) -> bool {
    signal::default_action(signal) == DefaultAction::Core
}

/// Whether a process is stopped, and what its parent has yet to hear of it.
#[derive(Clone, Copy, Default)]
pub struct Jobs {
    /// The signal that stops it, from the moment the first thread does until
    /// `SIGCONT`.
    stopping: Option<u8>,
    /// Every thread has stopped.
    stopped: bool,
    /// The last stop or continue, until a wait collects it.
    change: Option<Change>,
    /// What the parent gets a `SIGCHLD` for.
    untold: Option<Untold>,
    /// It is being killed: it neither stops nor goes on any more, and its parent
    /// hears of the end only.
    killed: bool,
}

#[derive(Clone, Copy)]
enum Untold {
    Ended,
    Changed(Change),
}

/// The leaders of the processes whose parents have something to hear.
static UNTOLD: SlotMask = SlotMask::new();

fn jobs_of(tasks: &mut [Option<Task>; MAX_TASKS], leader: usize) -> Option<&mut Jobs> {
    tasks[leader].as_mut().map(|task| &mut task.linux.jobs)
}

/// Threads of `slot`'s process have stopped for `sig`. If these were the last, so
/// has the process.
pub(super) fn stop(tasks: &mut [Option<Task>; MAX_TASKS], slot: usize, sig: u8) {
    let leader = leader_of(tasks, slot);
    if let Some(jobs) = jobs_of(tasks, leader).filter(|jobs| !jobs.killed) {
        jobs.stopping.get_or_insert(sig);
    }
    settle(tasks, leader);
}

/// A process that is stopping has stopped when none of its threads runs any more.
fn settle(tasks: &mut [Option<Task>; MAX_TASKS], leader: usize) {
    let jobs = tasks[leader].as_ref().map(|task| task.linux.jobs);
    let Some(Jobs {
        stopping: Some(sig),
        stopped: false,
        ..
    }) = jobs
    else {
        return;
    };
    let states = || {
        members(tasks, leader)
            .filter_map(|slot| tasks[slot].as_ref())
            .map(|task| task.state)
            .filter(|state| *state != TaskState::Done)
    };
    let stands = |state| {
        matches!(
            state,
            TaskState::Blocked {
                wait: WaitKind::Signal,
                ..
            }
        )
    };
    if states().next().is_none() || !states().all(stands) {
        return;
    }
    if let Some(jobs) = jobs_of(tasks, leader) {
        jobs.stopped = true;
        note(jobs, leader, Change::Stopped(sig), Change::Stopped(sig));
    }
}

/// `SIGCONT` for `slot`'s process: it goes on if it was stopped. One that was
/// only about to be tells its parent of the stop after all, as on Linux.
pub(super) fn resume(tasks: &mut [Option<Task>; MAX_TASKS], slot: usize) {
    let leader = leader_of(tasks, slot);
    let Some(jobs) = jobs_of(tasks, leader) else {
        return;
    };
    let Some(sig) = jobs.stopping.take() else {
        return;
    };
    let told = if core::mem::take(&mut jobs.stopped) {
        Change::Continued
    } else {
        Change::Stopped(sig)
    };
    note(jobs, leader, Change::Continued, told);
}

fn note(jobs: &mut Jobs, leader: usize, change: Change, told: Change) {
    jobs.change = Some(change);
    jobs.untold = Some(Untold::Changed(told));
    UNTOLD.set(leader);
}

/// `slot` has ended. With it the process, if `parent_hears`; the others may all
/// be stopped already, else.
pub(super) fn ended(tasks: &mut [Option<Task>; MAX_TASKS], slot: usize, parent_hears: bool) {
    let leader = leader_of(tasks, slot);
    if !parent_hears {
        settle(tasks, leader);
    } else if let Some(jobs) = jobs_of(tasks, leader) {
        jobs.untold = Some(Untold::Ended);
        UNTOLD.set(leader);
    }
}

/// `slot`'s process is being killed ([`Jobs::killed`]). Its threads may end one by
/// one, and others find the stop that it was sent meanwhile.
pub(super) fn killed(tasks: &mut [Option<Task>; MAX_TASKS], slot: usize) {
    let leader = leader_of(tasks, slot);
    if let Some(jobs) = jobs_of(tasks, leader) {
        *jobs = Jobs {
            untold: jobs.untold,
            killed: true,
            ..Jobs::default()
        };
    }
}

/// Tell the parents what was noted. Call with the task table unlocked. In the
/// tick, which may have interrupted who holds the credentials, one whose user
/// cannot be read is left for the next.
pub(super) fn tell() {
    if !UNTOLD.any() {
        return;
    }
    let mut changed = false;
    for leader in UNTOLD.take().iter() {
        let Some(uid) = credentials::try_user_of(leader) else {
            UNTOLD.set(leader);
            continue;
        };
        let Some((parent, change)) = take_untold(leader) else {
            continue;
        };
        let stop = matches!(change, Change::Stopped(_) | Change::Continued);
        changed |= stop;
        if parent == KERNEL_TASK || (stop && signal::ignores_stops(parent)) {
            continue;
        }
        let (code, status) = change.child_code();
        signal::post_sigchld(
            parent,
            SigInfo {
                code,
                pid: leader,
                uid,
                addr: u64::from(status),
            },
        );
    }
    // Of an end they hear as before (`process::after_finish`).
    if changed {
        CHILD_EXIT.notify_all();
    }
}

fn take_untold(leader: usize) -> Option<(usize, Change)> {
    let mut tasks = TASKS.lock();
    let task = tasks[leader].as_mut()?;
    let change = match task.linux.jobs.untold.take()? {
        Untold::Ended => Change::ending(task.exit_status, task.linux.term_signal),
        Untold::Changed(change) => change,
    };
    Some((task.parent, change))
}

fn user_of(slot: usize) -> u32 {
    credentials::ids_of(slot, Whose::User).real
}

/// Whether `slot`'s process has stopped or is about to.
pub(super) fn stopping(slot: usize) -> bool {
    let tasks = TASKS.lock();
    let leader = tasks[leader_of(&tasks, slot)].as_ref();
    leader.is_some_and(|task| task.linux.jobs.stopping.is_some())
}

/// What a wait wants to hear of.
#[derive(Clone, Copy)]
pub struct Want {
    pub ended: bool,
    pub stopped: bool,
    pub continued: bool,
}

/// What a wait heard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct News {
    pub pid: usize,
    /// The child's real user.
    pub uid: u32,
    pub change: Change,
    /// The time the child, and the children it collected, have run for.
    pub spent: Spent,
}

/// Why a wait ended without news.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoNews {
    /// There is no child that it could be about.
    NoChild,
    Interrupted,
}

/// Wait `until` then (`arch::time::monotonic_ns`; `None`: as long as it takes)
/// for what became of a child that `filter` accepts. Nothing in time is
/// `Ok(None)`, also at once, when `until` is over. A child that has ended is
/// gone with that, and a change is told once; with `keep` (`WNOWAIT`) both stay
/// for the next wait.
///
/// The children are looked at again after every wake: one that another
/// thread collected while this one slept is [`NoNews::NoChild`], not a wait for
/// news that never come. Interrupts are off, so nothing happens between the look
/// and the park.
pub fn wait_child(
    filter: ChildFilter,
    want: Want,
    keep: bool,
    until: Option<u64>,
) -> Result<Option<News>, NoNews> {
    loop {
        if !has_child(filter, want.ended) {
            return Err(NoNews::NoChild);
        }
        let news = want
            .ended
            .then(|| ending(filter, keep))
            .flatten()
            .or_else(|| change(filter, want, keep));
        if news.is_some() {
            return Ok(news);
        }
        if until.is_some_and(|end| monotonic_ns() >= end) {
            return Ok(None);
        }
        if CHILD_EXIT.wait_ns(current(), until) == WakeReason::Interrupted {
            return Err(NoNews::Interrupted);
        }
    }
}

/// Whether the caller has a child that `filter` accepts. One that has ended
/// counts only for who waits for that (`ended`).
pub fn has_child(filter: ChildFilter, ended: bool) -> bool {
    let me = current();
    let tasks = TASKS.lock();
    tasks.iter().enumerate().any(|(slot, task)| {
        task.as_ref().is_some_and(|task| {
            slot != me
                && is_child_of(&tasks, me, task)
                && filter.accepts(slot, task)
                && (ended || task.state != TaskState::Done || !reapable(&tasks, slot, task))
        })
    })
}

/// A child that has ended; collected, unless the caller wants to `keep` it.
fn ending(filter: ChildFilter, keep: bool) -> Option<News> {
    let (pid, status, signal) = peek_child_filtered(filter)?;
    let uid = user_of(pid);
    let spent = cputime::of_child(pid);
    if !keep {
        reap_child_filtered(ChildFilter::Pid(pid))?;
    }
    Some(News {
        pid,
        uid,
        change: Change::ending(status, signal),
        spent,
    })
}

/// A child that has stopped or gone on.
fn change(filter: ChildFilter, want: Want, keep: bool) -> Option<News> {
    let me = current();
    let mut tasks = TASKS.lock();
    let (pid, change) = (1..MAX_TASKS).find_map(|slot| {
        let task = tasks[slot].as_ref()?;
        let change = task.linux.jobs.change.filter(|change| match change {
            Change::Stopped(_) => want.stopped,
            _ => want.continued,
        })?;
        let over = task.state == TaskState::Done && reapable(&tasks, slot, task);
        (is_child_of(&tasks, me, task)
            && !same_process(&tasks, slot, me)
            && filter.accepts(slot, task)
            && !over)
            .then_some((slot, change))
    })?;
    if let Some(jobs) = jobs_of(&mut tasks, pid).filter(|_| !keep) {
        jobs.change = None;
    }
    drop(tasks);
    Some(News {
        pid,
        uid: user_of(pid),
        change,
        spent: cputime::of_child(pid),
    })
}
