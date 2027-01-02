//! When the robust mutexes of a thread that was ended are given up
//! (`process::linux::robust` has the how): once it is `Done`, in task context,
//! with the task table unlocked, and before its address space goes. So it is done
//! beside its descriptors, and again by whoever reaps it or runs `execve` in
//! its process, in case the timer's sweep ended it and nobody came by since.

use alloc::vec::Vec;

use super::bumps::{robust_left, spend_robust};
use super::family::{leader_of, members};
use super::{Task, TaskState, MAX_TASKS, TASKS};
use crate::ipc::sysv::sem;
use crate::mem::AddressSpace;
use crate::process::linux::robust::release_dead;

/// Give up the mutexes the finished task in `slot` held, if that is still to
/// do. Its address space goes only when it is reaped.
pub(super) fn release_robust(slot: usize) {
    let (held, ended) = {
        let mut tasks = TASKS.lock();
        let held = match tasks[slot].as_mut() {
            Some(task) if task.state == TaskState::Done => take_robust(task),
            _ => None,
        };
        (held, ended_process(&tasks, slot))
    };
    release_held(slot, held);
    // So are the semaphores its process wanted back as they were.
    if let Some(pid) = ended {
        sem::process_gone(pid);
    }
}

/// The process of the finished task in `slot`, if nothing of it runs any more.
fn ended_process(tasks: &[Option<Task>; MAX_TASKS], slot: usize) -> Option<usize> {
    let done = |task: &Task| task.state == TaskState::Done;
    tasks[slot].as_ref().filter(|task| done(task))?;
    members(tasks, slot)
        .all(|other| tasks[other].as_ref().is_none_or(done))
        .then(|| leader_of(tasks, slot))
}

/// [`release_robust`] for every finished thread of `aspace`, which an
/// `execve` is about to leave.
pub fn release_robust_in(aspace: AddressSpace) {
    let held: Vec<(usize, _)> = TASKS
        .lock()
        .iter_mut()
        .enumerate()
        .filter_map(|(slot, task)| {
            let task = task.as_mut()?;
            let ours = task.aspace == aspace && task.state == TaskState::Done;
            ours.then(|| (slot, take_robust(task)))
        })
        .collect();
    for (slot, held) in held {
        release_held(slot, held);
    }
}

/// The robust list of `task` and the address space it is in, once.
pub(super) fn take_robust(task: &mut Task) -> Option<(AddressSpace, u64)> {
    let head = core::mem::take(&mut task.linux.robust_head);
    (head != 0).then_some((task.aspace, head))
}

/// Walk the list [`take_robust`] gave for the task that is or was in `slot`,
/// with the table unlocked and the address space still there.
pub(super) fn release_held(slot: usize, held: Option<(AddressSpace, u64)>) {
    let Some((aspace, head)) = held else {
        return;
    };
    let looked = release_dead(aspace, slot, head, robust_left(aspace));
    spend_robust(aspace, looked);
}
