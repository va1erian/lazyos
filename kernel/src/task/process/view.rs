//! The processes as others may see them: what `os.lazy.process.v1`
//! (`ipc::kernel_services::process`) answers and the files under `/proc` are
//! written from (docs/architecture/procfs.md).
//!
//! A process is its thread-group leader's slot. Each function reads the task
//! table once, so an answer is of one moment; the next one may find the pid
//! gone or another process's. Nothing here decides what the caller may be told:
//! the service does.

use alloc::vec::Vec;

use crate::task::family::{self, leader_of};
use crate::task::{linuxstate, Task, TaskState, MAX_TASKS, TASKS};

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
    /// 100 Hz ticks: the thread's, or those of every thread still there.
    pub cpu_ticks: u64,
    /// The name the program runs under, and its length.
    pub comm: ([u8; 16], usize),
    /// The name the kernel gave the task.
    pub kernel_name: &'static str,
}

type Table = [Option<Task>; MAX_TASKS];

/// Whether `slot` is a process: its own leader.
fn is_process(tasks: &Table, slot: usize) -> bool {
    tasks.get(slot).is_some_and(|task| task.is_some()) && leader_of(tasks, slot) == slot
}

/// The threads of process `pid`, lowest first: its leader, and every other one
/// that has not finished.
fn threads_of(tasks: &Table, pid: usize) -> impl Iterator<Item = usize> + '_ {
    tasks
        .iter()
        .enumerate()
        .filter(move |(slot, task)| {
            task.as_ref().is_some_and(|task| {
                *slot == pid || (task.state != TaskState::Done && leader_of(tasks, *slot) == pid)
            })
        })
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
    let tasks = TASKS.lock();
    if !is_process(&tasks, pid) {
        return None;
    }
    let (mut count, mut ticks, mut found) = (0, 0u64, tid.is_none());
    for slot in threads_of(&tasks, pid) {
        count += 1;
        ticks = ticks.saturating_add(tasks[slot].as_ref().map_or(0, |task| task.cpu_ticks));
        found |= tid == Some(slot);
    }
    let slot = tid.unwrap_or(pid);
    let task = tasks.get(slot)?.as_ref().filter(|_| found)?;
    Some(ProcView {
        pid,
        tid: slot,
        ppid: family::ppid(&tasks, pid),
        pgid: task.pgid,
        sid: task.sid,
        state: task.state,
        threads: count,
        nice: task.linux.sched.nice,
        cpu_ticks: if tid.is_some() { task.cpu_ticks } else { ticks },
        comm: linuxstate::comm_of(task),
        kernel_name: task.name,
    })
}
