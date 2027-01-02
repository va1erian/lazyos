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

use crate::ipc::credentials::{self, Ids};
use crate::task::cputime::{self, Spent};
use crate::task::family::{self, first_thread};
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
    /// 100 Hz ticks: the thread's, or those of every thread the process had.
    pub cpu_ticks: u64,
    /// The same time, exactly, and that of the children it has waited for.
    pub time: Spent,
    pub children: Spent,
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

/// Whether `slot` is a process, and not a thread of one (a finished thread that
/// an `execve` left in the old address space is still a thread).
fn is_process(tasks: &Table, slot: usize) -> bool {
    let task = tasks.get(slot).and_then(|task| task.as_ref());
    task.is_some_and(|task| task.linux.tgid == 0)
}

/// The threads of process `pid`, lowest first: the first one, and every other
/// that has not finished.
fn threads_of(tasks: &Table, pid: usize) -> impl Iterator<Item = usize> + '_ {
    let first = first_thread(tasks, pid);
    family::members(tasks, pid).filter(move |&slot| {
        let live = |task: &Task| task.state != TaskState::Done;
        slot == first || tasks[slot].as_ref().is_some_and(live)
    })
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
    let all = family::members(&tasks, pid).fold(leader.linux.gone.ticks, |sum, slot| {
        sum.saturating_add(tasks[slot].as_ref().map_or(0, |task| task.cpu_ticks))
    });
    let (users, groups, own) = credentials::seen_by(me, slot);
    Some(ProcView {
        pid,
        tid: tid.unwrap_or(pid),
        ppid: family::ppid(&tasks, pid),
        pgid: task.pgid,
        sid: task.sid,
        state: task.state,
        threads: threads_of(&tasks, pid).count(),
        nice: task.linux.sched.nice,
        cpu_ticks: if tid.is_some() { task.cpu_ticks } else { all },
        time: match tid {
            Some(_) => cputime::of_task(slot, task),
            None => cputime::of_process(&tasks, pid),
        },
        children: match tid {
            Some(_) => Spent::default(),
            None => leader.linux.children,
        },
        comm: linuxstate::comm_of(task),
        kernel_name: task.name,
        users,
        groups,
        own,
    })
}
