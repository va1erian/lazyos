//! Process tree, process groups and sessions (issue #59).
//!
//! Linux gives every process a `pid`, collects processes into process groups
//! (`pgid`) and groups into sessions (`sid`). LazyOS keeps the pid equal to the
//! scheduler slot: the Linux shim has always reported the slot as the pid, and
//! the ABI fixtures rely on that value being stable, so a separate pid space
//! would be churn without payoff until pid namespaces / credentials (#68).
//! Groups and sessions are therefore modelled *separately* from the pid:
//! [`Task::pgid`] and [`Task::sid`] hold the **pid of the leader** (which is
//! also its slot).
//!
//! The tree is derived, not linked: `MAX_TASKS` is 16, so scanning the task
//! table for `parent == slot` is cheaper than maintaining child lists on every
//! fork/reap and cannot go stale. When a task dies, every task whose parent is
//! that slot is re-parented to the kernel/init task (slot 0, pid 0), so
//! `ppid == 0` means init. This is Linux's "re-parent to init" rule with init
//! living in slot 0.
//!
//! The syscall semantics follow Linux:
//!
//! * a process may only change its own group or one of its children's
//!   (`setpgid`);
//! * a group must already exist in the target's session, or be formed by the
//!   target itself (`pgid == pid`);
//! * a session leader cannot be moved into another group, and crossing
//!   sessions is `EPERM`;
//! * `setsid` fails while the caller is a group leader (`pgid == pid`).
//!
//! Every death funnels through [`finish`] (or its lock-held variant
//! [`finish_locked`]), which is also where the signal layer (#60) hooks
//! `SIGCHLD` in: the parent is notified on its own wait queue *and* gets the
//! signal pending (a handler wakes it, a default-disposition parent is only
//! recorded).
//!
//! Per-process termination is the signal layer's (`signal::end_process`).

use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use super::family::{self, deliver_parent_death, release_children_locked, same_process};
use super::wait::CHILD_EXIT;
use super::{Task, TaskState, KERNEL_TASK, MAX_TASKS, NEEDS_REDRAW, PENDING_CLOSE, TASKS};

pub mod view;

/// Failures of the group/session syscalls, mapped to errno by `process::linux`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupError {
    /// No live process with that pid, or none that the caller may move (itself or
    /// a child of its).
    NoSuchProcess,
    /// The move crosses sessions, targets a session leader or a group that the
    /// session has not.
    NotPermitted,
    /// The child runs a program of its own by now (Linux `EACCES`).
    Executed,
    /// The requested pgid is negative (Linux `EINVAL`).
    Invalid,
}

/// One row of [`process_list`]: the kernel-side view of a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessInfo {
    pub slot: usize,
    pub pid: usize,
    pub ppid: usize,
    pub pgid: usize,
    pub sid: usize,
    /// Placeholder until credentials land (#68): every task runs as uid 0.
    pub uid: u32,
    pub state: TaskState,
    pub name: &'static str,
}

/// The pid of a task slot. Pids are slots by design (see the module docs).
pub fn pid_of(slot: usize) -> usize {
    slot
}

/// The parent pid of a slot (`getppid`): the thread-group leader of the
/// process that forked its process; 0 is the kernel/init task.
pub fn ppid_of(slot: usize) -> usize {
    family::ppid(&TASKS.lock(), slot)
}

/// The process group id of a slot.
pub fn pgid_of(slot: usize) -> usize {
    TASKS
        .lock()
        .get(slot)
        .and_then(|task| task.as_ref())
        .map(|task| task.pgid)
        .unwrap_or(0)
}

/// The session id of a slot. Introspection API for tools/tests (#59).
#[allow(dead_code)]
pub fn sid_of(slot: usize) -> usize {
    TASKS
        .lock()
        .get(slot)
        .and_then(|task| task.as_ref())
        .map(|task| task.sid)
        .unwrap_or(0)
}

/// The session of process group `group` while the group has a live member
/// (every member of a group shares its session).
pub fn group_session(group: usize) -> Option<usize> {
    let tasks = TASKS.lock();
    tasks
        .iter()
        .flatten()
        .find(|task| task.pgid == group && task.state != TaskState::Done)
        .map(|task| task.sid)
}

/// Whether session `sid` still has a live member: a terminal stays a
/// session's controlling terminal only while the session exists.
pub fn session_alive(sid: usize) -> bool {
    sid != 0
        && TASKS
            .lock()
            .iter()
            .flatten()
            .any(|task| task.sid == sid && task.state != TaskState::Done)
}

/// The slot holding pid `pid`, if occupied. Introspection API for tools/tests.
#[allow(dead_code)]
pub fn find_by_pid(pid: usize) -> Option<usize> {
    let tasks = TASKS.lock();
    find_by_pid_locked(&tasks, pid)
}

/// The slots whose parent is `slot`: the process tree derived on demand.
/// Introspection API for tools/tests (#59).
#[allow(dead_code)]
pub fn children_of(slot: usize) -> Vec<usize> {
    let tasks = TASKS.lock();
    (1..MAX_TASKS)
        .filter(|&index| {
            tasks[index]
                .as_ref()
                .is_some_and(|task| task.parent == slot)
        })
        .collect()
}

/// Snapshot the task table as process rows, oldest slot first (the kernel task
/// included, as pid 0). Introspection API for tools/tests (#59).
#[allow(dead_code)]
pub fn process_list() -> Vec<ProcessInfo> {
    let tasks = TASKS.lock();
    tasks
        .iter()
        .enumerate()
        .filter_map(|(slot, task)| {
            task.as_ref().map(|task| ProcessInfo {
                slot,
                pid: pid_of(slot),
                ppid: task.parent,
                pgid: task.pgid,
                sid: task.sid,
                uid: 0,
                state: task.state,
                name: task.name,
            })
        })
        .collect()
}

/// Mark `slot` finished with `status` and re-parent its tasks to init.
///
/// Returns whether the task was running; a slot that is already `Done` keeps
/// its old status (a second exit is a no-op). This is the single place a task
/// dies, so the tree update is atomic with the state change: a child can never
/// observe a `Done` parent as its `ppid`.
pub(crate) fn finish(slot: usize, status: u64) -> bool {
    let parent = {
        let mut tasks = TASKS.lock();
        finish_locked(&mut tasks, slot, status)
    };
    let Some(parent) = parent else {
        return false;
    };
    after_finish(parent);
    true
}

/// The side effects of a [`finish_locked`] that returned `parent`, run once
/// the task table lock is dropped.
pub(crate) fn after_finish(parent: usize) {
    deliver_parent_death();
    // The dead task's pipe ends close now, so a reader that has not reaped it
    // yet still sees end-of-file.
    super::close_exited_fds();
    NEEDS_REDRAW.store(true, Ordering::Relaxed);
    crate::dev::silence_exited();
    // A zombie holds no device claim (issue #496).
    crate::dev::release_exited();
    // The child-exit event is both a `SIGCHLD` and a wait-queue notification:
    // the signal is recorded/queued (and wakes a handler-armed parent), while
    // every `wait4` sleeper is woken to re-check for a reapable child. Both run
    // after dropping the task table, in queue-before-table order.
    family::count_notification(parent);
    super::jobs::tell();
    super::childbell::ring(parent);
    CHILD_EXIT.notify_all();
}

/// [`finish`] on a caller-held task table, returning the parent to tell (0:
/// nobody, see [`family::notify_target`]) so the caller can post `SIGCHLD`
/// after releasing the lock. The timer signal
/// sweep (`task::signal::sweep`) needs this: it runs on the scheduler's lock
/// and cannot re-enter `finish`.
pub(crate) fn finish_locked(
    tasks: &mut [Option<Task>; MAX_TASKS],
    slot: usize,
    status: u64,
) -> Option<usize> {
    let parent = {
        let task = tasks[slot].as_mut()?;
        if task.state == TaskState::Done {
            return None;
        }
        task.state = TaskState::Done;
        task.wake_reason = None;
        task.exit_status = status;
        task.parent
    };
    family::leave_to_leader(tasks, slot);
    // Who hears of it: not the parent of a leader whose threads still run.
    // Init (slot 0) hears of exits through the child-exit queue alone, so
    // "nobody" is slot 0 too.
    let parent = family::notify_target(tasks, slot, parent).unwrap_or(KERNEL_TASK);
    super::jobs::ended(tasks, slot, parent != KERNEL_TASK);
    super::runq::sync(tasks, slot);
    // Running on another CPU: it must leave that CPU to be reaped (S8.3c).
    super::kick::nudge(slot);
    super::yieldlock::forget_wait(slot);
    super::procexit::note_exit(tasks, slot, status);
    // Stop the dead task's devices (interrupt line, DMA) and close its
    // descriptors before its parent can be slow to reap it; the actual work
    // runs later in task context, outside this lock.
    crate::dev::note_task_exited(slot);
    PENDING_CLOSE.set(slot);
    drop_timers_if_last(tasks, slot);
    let reparented = release_children_locked(tasks, slot);
    if reparented > 0 {
        serial_println!("proc: task {slot} died; re-parented {reparented} task(s) to init");
    }
    Some(parent)
}

/// Delete the interval and POSIX timers of `slot`'s process when `slot` was
/// its last live thread: a zombie must not keep signalling (or keep the
/// deadline timer firing) until it is reaped.
fn drop_timers_if_last(tasks: &[Option<Task>; MAX_TASKS], slot: usize) {
    if super::itimer::in_use() == 0 {
        return;
    }
    let Some(aspace) = tasks[slot].as_ref().map(|task| task.aspace) else {
        return;
    };
    let others = tasks.iter().enumerate().any(|(other, task)| {
        other != slot
            && task
                .as_ref()
                .is_some_and(|task| task.aspace == aspace && task.state != TaskState::Done)
    });
    if !others {
        super::itimer::forget(aspace);
    }
}

/// `setpgid(pid, pgid)` semantics (issue #59).
///
/// `caller` may change its own group (`pid == 0` or `pid == caller`) or one of
/// its children's. The target must be in the caller's session, must not be a
/// session leader, and `pgid` (0 means "the target's pid", forming a new group)
/// must name an existing process in that session. Zombies cannot be re-grouped.
///
/// Group and session are the process's: whichever thread asks, its leader is
/// meant and every thread's slot is written ([`regroup`]).
pub(crate) fn setpgid(caller: usize, pid: i64, pgid: i64) -> Result<(), GroupError> {
    if pgid < 0 {
        return Err(GroupError::Invalid);
    }
    let mut tasks = TASKS.lock();
    let caller = family::leader_of(&tasks, caller);
    let target = resolve_pid_locked(&tasks, caller, pid)?;
    if family::leader_of(&tasks, target) != target {
        return Err(GroupError::Invalid);
    }
    let over = |slot: usize| {
        tasks[slot]
            .as_ref()
            .is_some_and(|t| t.state == TaskState::Done)
    };
    let ended = family::members(&tasks, target).all(over);
    let (target_pid, target_sid, target_pgid, target_parent, caller_sid) = {
        let Some(target_task) = tasks[target].as_ref() else {
            return Err(GroupError::NoSuchProcess);
        };
        let Some(caller_task) = tasks[caller].as_ref() else {
            return Err(GroupError::NoSuchProcess);
        };
        (
            pid_of(target),
            target_task.sid,
            target_task.pgid,
            target_task.parent,
            caller_task.sid,
        )
    };
    if ended {
        return Err(GroupError::NoSuchProcess);
    }
    if target != caller && !same_process(&tasks, target_parent, caller) {
        return Err(GroupError::NoSuchProcess);
    }
    if caller_sid != target_sid {
        return Err(GroupError::NotPermitted);
    }
    let execed = |slot: usize| tasks[slot].as_ref().is_some_and(|t| t.linux.execed);
    if target != caller && family::members(&tasks, target).any(execed) {
        return Err(GroupError::Executed);
    }
    if target_sid == target_pid {
        return Err(GroupError::NotPermitted);
    }
    let new_pgid = if pgid == 0 { target_pid } else { pgid as usize };
    if new_pgid == target_pgid {
        return Ok(()); // already a member: `setpgid` is idempotent
    }
    // Forming a group whose number another process already uses would join
    // it, not form it (a stale group of a leader whose slot was reused:
    // issue #880). Slot allocation keeps that from happening; this refuses
    // it should it ever.
    if new_pgid == target_pid && number_in_use_outside(&tasks, target, new_pgid, true) {
        return Err(GroupError::NotPermitted);
    }
    if new_pgid != target_pid
        && !tasks
            .iter()
            .flatten()
            .any(|task| task.sid == target_sid && task.pgid == new_pgid)
    {
        return Err(GroupError::NotPermitted);
    }
    regroup(&mut tasks, target, new_pgid, target_sid);
    Ok(())
}

/// Put the process of `leader` in group `pgid` of session `sid`.
fn regroup(tasks: &mut [Option<Task>; MAX_TASKS], leader: usize, pgid: usize, sid: usize) {
    for slot in 1..MAX_TASKS {
        if family::leader_of(tasks, slot) != leader {
            continue;
        }
        if let Some(task) = tasks[slot].as_mut() {
            task.pgid = pgid;
            task.sid = sid;
        }
    }
}

/// Whether a task outside `slot`'s process has `number` as its process group
/// or its session: a group or session of that number already exists, and
/// `slot` cannot found one with the same name (Linux's `EPERM`). With
/// `lineage_is_its_own`, descendants of `slot` do not count: they may hold
/// the number because `slot` formed that group itself earlier and left it
/// (`setpgid(0, 0)` back into it is legal), which no reused slot can cause.
fn number_in_use_outside(
    tasks: &[Option<Task>; MAX_TASKS],
    slot: usize,
    number: usize,
    lineage_is_its_own: bool,
) -> bool {
    tasks.iter().enumerate().any(|(other, task)| {
        task.as_ref()
            .is_some_and(|task| task.pgid == number || task.sid == number)
            && !same_process(tasks, other, slot)
            && !(lineage_is_its_own && descends_from(tasks, other, slot))
    })
}

/// Whether `slot` is a descendant of `ancestor` (parent links, bounded).
fn descends_from(tasks: &[Option<Task>; MAX_TASKS], slot: usize, ancestor: usize) -> bool {
    let mut at = slot;
    for _ in 0..MAX_TASKS {
        let Some(task) = tasks[at].as_ref() else {
            return false;
        };
        at = task.parent;
        if at == ancestor {
            return true;
        }
        if at == KERNEL_TASK {
            return false;
        }
    }
    false
}

/// `setsid()`: make `caller`'s process a session and group leader, returning the
/// new sid.
///
/// Fails with [`GroupError::NotPermitted`] while the caller is already a group
/// leader (`pgid == pid`), exactly like Linux's `EPERM`.
pub(crate) fn setsid(caller: usize) -> Result<usize, GroupError> {
    let mut tasks = TASKS.lock();
    let caller = family::leader_of(&tasks, caller);
    let pid = pid_of(caller);
    let Some(task) = tasks[caller].as_ref() else {
        return Err(GroupError::NoSuchProcess);
    };
    if task.pgid == pid || number_in_use_outside(&tasks, caller, pid, false) {
        return Err(GroupError::NotPermitted);
    }
    regroup(&mut tasks, caller, pid, pid);
    Ok(pid)
}

/// `getpgid(pid)`: the group of `pid` (0 = the caller). Unlike `getsid`,
/// Linux does not require the target to share the caller's session.
pub(crate) fn getpgid(caller: usize, pid: i64) -> Result<usize, GroupError> {
    let tasks = TASKS.lock();
    let target = resolve_pid_locked(&tasks, caller, pid)?;
    Ok(tasks[target].as_ref().map(|task| task.pgid).unwrap_or(0))
}

/// `getsid(pid)`: the session of `pid` (0 = the caller). Querying a process in
/// another session is `EPERM`, as in Linux.
pub(crate) fn getsid(caller: usize, pid: i64) -> Result<usize, GroupError> {
    let tasks = TASKS.lock();
    let target = resolve_pid_locked(&tasks, caller, pid)?;
    let caller_sid = tasks[caller]
        .as_ref()
        .map(|task| task.sid)
        .ok_or(GroupError::NoSuchProcess)?;
    let target_sid = tasks[target]
        .as_ref()
        .map(|task| task.sid)
        .ok_or(GroupError::NoSuchProcess)?;
    if target != caller && target_sid != caller_sid {
        return Err(GroupError::NotPermitted);
    }
    Ok(target_sid)
}

/// Move every task whose parent is `slot` to `new_parent` (an adoption).
///
/// Callers hold the task table lock: adoption must commit in the same critical
/// section as the death that caused it.
pub(super) fn reparent_children_locked(
    tasks: &mut [Option<Task>; MAX_TASKS],
    slot: usize,
    new_parent: usize,
) -> usize {
    if slot == new_parent {
        return 0;
    }
    let mut moved = 0;
    for task in tasks.iter_mut().flatten() {
        if task.parent == slot {
            task.parent = new_parent;
            moved += 1;
        }
    }
    moved
}

/// Resolve the pid argument of the group syscalls against the table: 0 means
/// "the caller"; anything else must name an occupied slot.
fn resolve_pid_locked(
    tasks: &[Option<Task>; MAX_TASKS],
    caller: usize,
    pid: i64,
) -> Result<usize, GroupError> {
    if pid == 0 {
        return if caller < MAX_TASKS && tasks[caller].is_some() {
            Ok(caller)
        } else {
            Err(GroupError::NoSuchProcess)
        };
    }
    if pid < 0 {
        return Err(GroupError::NoSuchProcess);
    }
    find_by_pid_locked(tasks, pid as usize).ok_or(GroupError::NoSuchProcess)
}

fn find_by_pid_locked(tasks: &[Option<Task>; MAX_TASKS], pid: usize) -> Option<usize> {
    (pid < MAX_TASKS && tasks[pid].is_some()).then_some(pid)
}
