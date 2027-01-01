//! The processes as others may see them: what `os.lazy.process.v1`
//! (`ipc::kernel_services::process`) answers and the files under `/proc` are
//! written from (docs/architecture/procfs.md).
//!
//! A process is its thread-group leader's slot. Each function holds the task
//! table once, for everything it reads (the credentials too, whose lock comes
//! after the table's), so an answer is of one moment and one process; the next
//! one may find the pid gone or another process's. Nothing here decides what the
//! caller may be told: the service does.

use alloc::vec::Vec;

use crate::ipc::credentials::{self, Ids, Whose};
use crate::task::family::{self, leader_of};
use crate::task::{cpustat, linuxstate, Task, TaskState, MAX_TASKS, TASKS};

/// One process, or one thread of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcView {
    pub pid: usize,
    /// The thread described; `pid` for the process itself.
    pub tid: usize,
    pub ppid: usize,
    pub pgid: usize,
    pub sid: usize,
    pub state: TaskState,
    /// Threads that still run, and the leader whether it does or not.
    pub threads: usize,
    pub nice: i8,
    /// 100 Hz ticks: the thread's, or those of every thread the process had.
    pub cpu_ticks: u64,
    /// The name the program runs under, and its length.
    pub comm: ([u8; 16], usize),
    /// The name the kernel gave the task.
    pub kernel_name: &'static str,
    pub users: Ids,
    pub groups: Ids,
    /// Whether the current task is of the same user, as for a signal.
    pub own: bool,
}

type Table = [Option<Task>; MAX_TASKS];

/// Whether `slot` is a process: its own leader.
fn is_process(tasks: &Table, slot: usize) -> bool {
    tasks.get(slot).is_some_and(|task| task.is_some()) && leader_of(tasks, slot) == slot
}

/// Every task of process `pid`, finished ones included.
fn members(tasks: &Table, pid: usize) -> impl Iterator<Item = (usize, &Task)> + '_ {
    let all = tasks.iter().enumerate();
    all.filter_map(|(slot, task)| Some((slot, task.as_ref()?)))
        .filter(move |(slot, _)| leader_of(tasks, *slot) == pid)
}

/// The thread process `pid` is described by: its leader, or the thread whose
/// `execve` ended that one and goes on under its pid.
fn first_thread(tasks: &Table, pid: usize) -> usize {
    members(tasks, pid)
        .find(|(_, task)| task.linux.leads && task.state != TaskState::Done)
        .map_or(pid, |(slot, _)| slot)
}

/// The threads of process `pid`, lowest first: the first one, and every other
/// that has not finished.
fn threads_of(tasks: &Table, pid: usize) -> impl Iterator<Item = usize> + '_ {
    let first = first_thread(tasks, pid);
    members(tasks, pid)
        .filter(move |(slot, task)| *slot == first || task.state != TaskState::Done)
        .map(|(slot, _)| slot)
}

/// Every process with a pid above `after`, lowest first, `most` at most. The
/// kernel itself (pid 0) is below them all.
pub fn processes(after: usize, most: usize) -> Vec<usize> {
    let tasks = TASKS.lock();
    (after.saturating_add(1)..MAX_TASKS)
        .filter(|&slot| is_process(&tasks, slot))
        .take(most)
        .collect()
}

/// The threads of process `pid` above `after`, `most` at most; `None` when
/// there is no such process.
pub fn threads(pid: usize, after: usize, most: usize) -> Option<Vec<usize>> {
    let tasks = TASKS.lock();
    is_process(&tasks, pid).then(|| {
        threads_of(&tasks, pid)
            .filter(|&slot| slot > after)
            .take(most)
            .collect()
    })
}

/// Process `pid`, or only its thread `tid`.
pub fn view(pid: usize, tid: Option<usize>) -> Option<ProcView> {
    let me = crate::task::current();
    let tasks = TASKS.lock();
    if !is_process(&tasks, pid) {
        return None;
    }
    let slot = match tid {
        None => first_thread(&tasks, pid),
        Some(tid) => threads_of(&tasks, pid).find(|&slot| slot == tid)?,
    };
    let task = tasks[slot].as_ref()?;
    let leader = tasks[pid].as_ref()?;
    // A thread that ends leaves its time to the process, which must never seem
    // to have run for less than it had before.
    let all = members(&tasks, pid).fold(cpustat::retired(pid), |sum, (_, task)| {
        sum.saturating_add(task.cpu_ticks)
    });
    Some(ProcView {
        pid,
        tid: tid.unwrap_or(pid),
        ppid: family::ppid(&tasks, pid),
        pgid: leader.pgid,
        sid: leader.sid,
        state: task.state,
        threads: threads_of(&tasks, pid).count(),
        nice: task.linux.sched.nice,
        cpu_ticks: if tid.is_some() { task.cpu_ticks } else { all },
        comm: linuxstate::comm_of(task),
        kernel_name: task.name,
        users: credentials::ids_of(slot, Whose::User),
        groups: credentials::ids_of(slot, Whose::Group),
        own: credentials::same_user(me, slot),
    })
}
