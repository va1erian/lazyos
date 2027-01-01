//! Task exit, reaping and address-space reclamation.

use super::*;
use crate::mem::AddressSpace;

/// Mark the current task finished with an exit status and re-parent its
/// children to the kernel/init task (see [`process::finish`]).
pub fn finish_current(code: u64) {
    process::finish(current(), code);
}

/// Undo a spawn whose child has not run yet: end the child in `slot` and free
/// its slot at once (issue #446: a child whose credential stamp failed must
/// never run with the caller's identity). No `SIGCHLD` is posted: the caller
/// never learned the pid. False when `slot` is not an unfinished child of the
/// current task.
pub fn abort_unstarted_child(slot: usize) -> bool {
    if !is_child(slot) {
        return false;
    }
    let ended = {
        let mut tasks = TASKS.lock();
        process::finish_locked(&mut tasks, slot, ABORTED_SPAWN_STATUS).is_some()
    };
    // Its descriptors (none yet, but the table exists) close with the reap.
    close_exited_fds();
    ended && reap_child_slot(slot).is_some()
}

/// The exit status [`abort_unstarted_child`] records (as if `SIGKILL`ed); no
/// one reads it, the slot is reaped at once.
const ABORTED_SPAWN_STATUS: u64 = 128 + 9;

/// End every task that shares the current address space: Linux's
/// `exit_group`, which ends the *thread group* rather than one thread
/// ([`signal::end_process`]: a sibling parked inside the kernel unwinds and
/// dies at its syscall return instead of being marked `Done` holding a lock).
/// Returns the `clear_child_tid` addresses of the threads that had one so the
/// caller can zero them and futex-wake any joiner (the Linux shim does that
/// part).
pub fn exit_thread_group(status: u64) -> Vec<u64> {
    let aspace = TASKS.lock()[current()].as_ref().map(|task| task.aspace);
    let Some(aspace) = aspace else {
        return Vec::new();
    };
    // A thread another thread's `execve` is ending goes alone: the exec
    // wins, as on Linux.
    if signal::finish_exec_victim(current(), status) {
        return Vec::new();
    }
    let tids: Vec<u64> = TASKS
        .lock()
        .iter()
        .enumerate()
        .filter_map(|(slot, task)| {
            let task = task.as_ref()?;
            let live =
                slot != KERNEL_TASK && task.aspace == aspace && task.state != TaskState::Done;
            (live && task.clear_child_tid != 0).then_some(task.clear_child_tid)
        })
        .collect();
    signal::end_process(aspace, status, false);
    tids
}

/// The current task's process group id.
pub fn pgid() -> usize {
    process::pgid_of(current())
}

/// The current task's parent pid (0 = the kernel/init task).
pub fn ppid() -> usize {
    process::ppid_of(current())
}

/// Whether the current task has any children (the harness; `wait4` uses
/// [`has_child_filtered`]).
#[allow(dead_code)]
pub fn has_children() -> bool {
    let tasks = TASKS.lock();
    let me = current();
    tasks
        .iter()
        .flatten()
        .any(|task| task.parent != 0 && super::family::is_child_of(&tasks, me, task))
}

/// Drop an address space's non-task state and release its user pages, page
/// tables and PML4 frame. The caller guarantees no live task references
/// `aspace`.
pub(super) fn release_address_space(aspace: AddressSpace) -> usize {
    // Give the per-uid user-memory charge this address space still holds back.
    crate::quota::forget_address_space(aspace);
    forget_bumps(aspace);
    signal::forget(aspace);
    super::itimer::forget(aspace);
    super::guard::forget(aspace);
    mem::free_user_table(aspace)
}

/// Remove `slot` if it holds a finished task that no `wait4` can ever collect:
/// a `clone(CLONE_VM)` thread or a kernel-started program has `parent == 0`,
/// so it has no reaper. Returns the removed task and whether another task
/// still shares its address space (so the space must outlive this removal),
/// or `None` when nothing was removed.
///
/// The task is handed back rather than dropped here: dropping it closes its
/// descriptors, and the last reference to a pipe end wakes the peer's wait
/// queue, which takes the task table (queue-before-table order). Dropping it
/// under the caller's `TASKS` lock would spin on that lock forever with
/// interrupts off (issue #404). The task's kernel stack (`KernelStack`) is
/// freed with it, when the caller drops the returned task with the table
/// unlocked: the task is `Done`, so nothing runs on that stack.
pub(super) fn take_finished(
    tasks: &mut [Option<Task>; MAX_TASKS],
    slot: usize,
) -> Option<(Task, bool)> {
    let reclaimable = tasks[slot].as_ref().is_some_and(|task| {
        task.state == TaskState::Done
            && task.parent == 0
            && super::family::reapable(tasks, slot, task)
    });
    if !reclaimable {
        return None;
    }
    // What the platform holds for the task (WebAssembly: its Worker, and a
    // program's memory on it) goes before the slot is free, under the
    // table's lock, so it cannot be a new task's.
    crate::arch::exec::reaped(slot);
    let dead = tasks[slot].take()?;
    super::cpustat::retire(tasks, slot, &dead);
    runq::sync(tasks, slot);
    let aspace = dead.aspace;
    let shared = tasks.iter().enumerate().any(|(other, task)| {
        other != slot && task.as_ref().is_some_and(|task| task.aspace == aspace)
    });
    Some((dead, shared))
}

/// Flag `slot` for task-context reclamation if it holds a finished parentless
/// task. Called from the scheduler with the task table locked; the actual
/// freeing is deferred to [`reclaim_pending`] (see [`PENDING_RECLAIM`]).
pub(super) fn mark_finished(tasks: &[Option<Task>; MAX_TASKS], slot: usize) {
    let finished_parentless = tasks[slot].as_ref().is_some_and(|task| {
        task.state == TaskState::Done
            && task.parent == 0
            && super::family::reapable(tasks, slot, task)
    });
    if finished_parentless {
        PENDING_RECLAIM.set(slot);
    }
}

/// Reclaim the finished parentless tasks the scheduler flagged: free their
/// slots, task-owned buffers and — when the removal leaves an address space
/// with no users — its pages, page tables and PML4 frame.
///
/// Must run with interrupts disabled in task context (a syscall entry or the
/// mux loop): dropping a dead task takes the heap lock, and unlike a preempted
/// task the current task holds none inside a critical section there.
///
/// Each slot is handled in its own critical section, and the dead task is
/// dropped only once the table is unlocked, for the reason [`take_finished`]
/// gives: its pipe ends may wake a peer, which re-takes the table (issue
/// #404). Interrupts are off and the CPU is single, so nothing changes the
/// table between two slots; a thread removed while a sibling is still
/// pending sees the space as shared, and the sibling's removal frees it.
pub fn reclaim_pending() {
    // A task the timer sweep ended has its descriptors closed here too.
    close_exited_fds();
    let pending = PENDING_RECLAIM.take();
    if pending.is_empty() {
        return;
    }
    let mut removed_any = false;
    for slot in pending.iter().filter(|slot| *slot != 0) {
        let Some((mut dead, shared)) = take_finished(&mut TASKS.lock(), slot) else {
            continue;
        };
        release_held(slot, take_robust(&mut dead));
        let aspace = dead.aspace;
        // The table lock is released (the guard was a temporary): closing
        // the dead task's descriptors may now wake a peer safely.
        drop(dead);
        crate::process::forget_task_args(slot);
        // Release what the dead task still holds in the Messenger fabric
        // before its address space goes away (`ipc::teardown_task` explains
        // why the order matters).
        crate::ipc::teardown_task(slot, aspace, shared);
        if !shared {
            let pages = mem::user_table_frame_count(aspace);
            let released = release_address_space(aspace);
            let stats = mem::frame_stats();
            serial_println!(
                "mem: reclaimed address space {aspace:?}: {pages} pages, released {released} frames, {} free of {}",
                stats.free,
                stats.total
            );
        }
        removed_any = true;
    }
    if removed_any {
        // A `clone` sleeping on table pressure can return early. Queue before
        // task table order holds: no table lock is held here.
        wait::SLOT.notify_all();
    }
}

/// Close the descriptors of every finished task flagged in [`PENDING_CLOSE`],
/// as Linux does at exit: the last write end of a pipe gives its reader
/// end-of-file even while the writer waits, unreaped, as a zombie.
///
/// Must run in task context with the task table unlocked: dropping a pipe end
/// wakes its peer, which takes the table (queue-before-table order, issue
/// #404), and other descriptors take the heap lock. A slot that was reaped and
/// reused before this ran holds a live task and is skipped, so a new task's
/// descriptors are never closed.
///
/// Like `fd_close`, each closed descriptor leaves the epoll instances in the
/// table that registered it, unless a live task sharing the instance still
/// holds the same file under that number (see [`orphaned_interests`]).
/// Otherwise an epoll inherited across `fork` would keep the exited child's
/// pipe write end open and its reader would never see end-of-file.
pub fn close_exited_fds() {
    for slot in PENDING_CLOSE.take().iter() {
        release_robust(slot);
        let (fds, orphaned) = {
            let mut tasks = TASKS.lock();
            let fds = match tasks[slot].as_mut() {
                Some(task) if task.state == TaskState::Done => task.fds.take_all(),
                _ => continue,
            };
            let orphaned = orphaned_interests(&tasks, &fds);
            (fds, orphaned)
        };
        for (epoll, fd, file) in &orphaned {
            Epoll::drop_fd_if(epoll, *fd, file);
        }
        drop(orphaned);
        drop(fds);
    }
}

/// Give up the mutexes the finished task in `slot` held, if that is still to
/// do. Its address space goes only when it is reaped.
fn release_robust(slot: usize) {
    let held = match TASKS.lock()[slot].as_mut() {
        Some(task) if task.state == TaskState::Done => take_robust(task),
        _ => None,
    };
    release_held(slot, held);
}

/// [`release_robust`] for every finished thread of `aspace`, which an
/// `execve` is about to leave.
pub fn release_robust_in(aspace: AddressSpace) {
    for slot in 1..MAX_TASKS {
        let ours = TASKS.lock()[slot]
            .as_ref()
            .is_some_and(|task| task.aspace == aspace);
        if ours {
            release_robust(slot);
        }
    }
}

/// The robust list of `task` and the address space it is in, once.
fn take_robust(task: &mut Task) -> Option<(AddressSpace, u64)> {
    let head = core::mem::take(&mut task.linux.robust_head);
    (head != 0).then_some((task.aspace, head))
}

/// Walk the list [`take_robust`] gave for the task that is or was in `slot`,
/// with the table unlocked and the address space still there.
fn release_held(slot: usize, held: Option<(AddressSpace, u64)>) {
    if let Some((aspace, head)) = held {
        crate::process::linux::robust::release_dead(aspace, slot, head);
    }
}

/// The interests of the epoll instances in an exited task's table `dead` that
/// no live task owns any more (`unowned_interests`), with their instance.
fn orphaned_interests(
    tasks: &[Option<Task>; MAX_TASKS],
    dead: &FdTable,
) -> Vec<(Arc<Epoll>, usize, Fd)> {
    let mut seen: Vec<Arc<Epoll>> = Vec::new();
    let mut orphaned = Vec::new();
    for (_, entry) in dead.iter() {
        let Fd::Epoll { epoll } = entry else {
            continue;
        };
        if seen.iter().any(|other| Arc::ptr_eq(other, epoll)) {
            continue;
        }
        seen.push(Arc::clone(epoll));
        for (fd, file) in unowned_interests(tasks, epoll) {
            orphaned.push((Arc::clone(epoll), fd, file));
        }
    }
    orphaned
}

/// The interests of `epoll` that no live task owns (`interest_owned`): what a
/// table that let go of the instance, or of the file, may have left behind. A
/// parent that closed a descriptor while its forked child still held it and
/// the instance kept the interest for the child; when the child then closes
/// the instance (an `exec` closes it before a higher-numbered descriptor) or
/// exits, nobody owns it, and it would keep its file open for good. The handles
/// are clones, to be dropped after the task table is unlocked.
pub(super) fn unowned_interests(
    tasks: &[Option<Task>; MAX_TASKS],
    epoll: &Arc<Epoll>,
) -> Vec<(usize, Fd)> {
    epoll.registered_where(|fd, file| !interest_owned(tasks, epoll, fd, file))
}

/// Whether a live task still holds both `epoll` and `file` under descriptor `fd`: then an interest
/// in `fd` registered on `epoll` is still someone's, and a close or an exit elsewhere must leave it.
/// Linux drops an interest only when its open file is gone; an instance shared across `fork` would
/// otherwise lose the parent's registrations whenever a child closed its copies (a child's `exec`
/// closes every close-on-exec descriptor).
pub(super) fn interest_owned(
    tasks: &[Option<Task>; MAX_TASKS],
    epoll: &Arc<Epoll>,
    fd: usize,
    file: &Fd,
) -> bool {
    tasks
        .iter()
        .flatten()
        .filter(|task| task.state != TaskState::Done)
        .any(|task| {
            task.fds.get(fd).is_some_and(|live| live.same_file(file))
                && task
                    .fds
                    .iter()
                    .any(|(_, held)| matches!(held, Fd::Epoll { epoll: other } if Arc::ptr_eq(other, epoll)))
        })
}

/// Take a finished child of the current task, freeing its slot and address
/// space. The address space is torn down only when the reaped child is its
/// last user: `clone(CLONE_VM)` threads share their creator's PML4 and would
/// otherwise be left with freed page tables.
///
/// The teardown runs after dropping the task lock: it is slow (and can lock
/// other state), while an interrupt here would otherwise self-deadlock on
/// `TASKS`.
pub fn reap_child() -> Option<(usize, u64)> {
    reap_matching(|_, _| true).map(|(slot, status, _)| (slot, status))
}

/// Which children a Linux `wait4`/`waitid` accepts: one pid, any child, or the
/// members of one process group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChildFilter {
    Any,
    Pid(usize),
    Group(usize),
}

impl ChildFilter {
    fn accepts(self, slot: usize, task: &Task) -> bool {
        match self {
            ChildFilter::Any => true,
            ChildFilter::Pid(pid) => slot == pid,
            ChildFilter::Group(pgid) => task.pgid == pgid,
        }
    }
}

/// Reap a finished child that `filter` accepts: `(pid, exit status, the
/// signal that ended it or 0)`.
pub fn reap_child_filtered(filter: ChildFilter) -> Option<(usize, u64, u8)> {
    reap_matching(|slot, task| filter.accepts(slot, task))
}

/// The finished child [`reap_child_filtered`] would take, left where it is
/// (`waitid` with `WNOWAIT`): `(pid, exit status, the signal that ended it or
/// 0)`, `None` while no accepted child is over. A waiter that wants to know a
/// child ended, but to collect it only later under a lock of its own, so that
/// nothing names a pid that was already collected.
pub fn peek_child_filtered(filter: ChildFilter) -> Option<(usize, u64, u8)> {
    let me = current();
    let tasks = TASKS.lock();
    runq::done()
        .iter()
        .filter(|&index| index != KERNEL_TASK)
        .find_map(|index| {
            let task = tasks[index].as_ref()?;
            (task.state == TaskState::Done
                && super::family::is_child_of(&tasks, me, task)
                && super::family::reapable(&tasks, index, task)
                && filter.accepts(index, task))
            .then_some((index, task.exit_status, task.linux.term_signal))
        })
}

/// Whether the caller has any child (finished or not) that `filter` accepts:
/// `wait4` answers `ECHILD` otherwise.
pub fn has_child_filtered(filter: ChildFilter) -> bool {
    let me = current();
    let tasks = TASKS.lock();
    tasks.iter().enumerate().any(|(slot, task)| {
        task.as_ref().is_some_and(|task| {
            slot != me && super::family::is_child_of(&tasks, me, task) && filter.accepts(slot, task)
        })
    })
}

/// [`reap_child`] restricted to the child in `slot`: `None` while it still
/// runs (or is not a child of the caller). `execve` of a native program waits
/// on exactly the program it started, whatever else the caller has forked.
pub fn reap_child_slot(slot: usize) -> Option<u64> {
    reap_matching(|index, _| index == slot).map(|(_, status, _)| status)
}

/// Whether `slot` holds a not-yet-reaped child of the current task's process.
pub fn is_child(slot: usize) -> bool {
    let me = current();
    let tasks = TASKS.lock();
    tasks
        .get(slot)
        .and_then(|task| task.as_ref())
        .is_some_and(|task| slot != me && super::family::is_child_of(&tasks, me, task))
}

/// The reaping body: take the first finished child whose slot `wanted` accepts.
fn reap_matching(wanted: impl Fn(usize, &Task) -> bool) -> Option<(usize, u64, u8)> {
    let me = current();
    let (index, status, aspace, shared, mut dead) = {
        let mut tasks = TASKS.lock();
        let mut found = None;
        // Only finished tasks can be reaped: the run queues index them, in
        // ascending slot order like the full scan this replaced.
        for index in runq::done().iter().filter(|&index| index != KERNEL_TASK) {
            let finished = tasks[index]
                .as_ref()
                .map(|task| {
                    task.state == TaskState::Done
                        && super::family::is_child_of(&tasks, me, task)
                        && super::family::reapable(&tasks, index, task)
                        && wanted(index, task)
                })
                .unwrap_or(false);
            if finished {
                // INVARIANT: `finished` was just computed from this same
                // `tasks[index]` under `TASKS.lock()`, held continuously
                // since; on today's single-CPU scheduler nothing else can
                // clear the slot in between. Revisit this unwrap if/when SMP
                // (platform-plan.md S8) lets another core touch `TASKS`
                // concurrently with a lock that isn't held for the whole
                // read-then-use span.
                #[allow(clippy::unwrap_used)]
                let task = tasks[index].as_ref().unwrap();
                let status = task.exit_status;
                let aspace = task.aspace;
                let shared = tasks.iter().enumerate().any(|(other, task)| {
                    other != index && task.as_ref().is_some_and(|task| task.aspace == aspace)
                });
                // As `take_finished`: before the slot is free.
                crate::arch::exec::reaped(index);
                let dead = tasks[index].take();
                if let Some(dead) = &dead {
                    super::cpustat::retire(&tasks, index, dead);
                }
                runq::sync(&tasks, index);
                found = Some((index, status, aspace, shared, dead));
                break;
            }
        }
        found?
    };
    let signal = dead.as_ref().map_or(0, |task| task.linux.term_signal);
    // A child the timer's sweep ended may come here first.
    release_held(index, dead.as_mut().and_then(take_robust));
    // Dropping the dead task closes its descriptors, which may wake a peer
    // blocked on a pipe it held. Must happen with `TASKS` unlocked: pipe
    // release takes the wait-queue lock and then the task table.
    drop(dead);
    // Its argument blocks (syscall 9) die with it.
    crate::process::forget_task_args(index);
    // The dead task's Messenger handles, buffers and mappings go before its
    // address space does.
    crate::ipc::teardown_task(index, aspace, shared);
    if !shared {
        let pages = mem::user_table_frame_count(aspace);
        let released = release_address_space(aspace);
        let stats = mem::frame_stats();
        serial_println!(
            "mem: reaped task {index}: {pages} pages, released {released} frames, {} free of {}",
            stats.free,
            stats.total
        );
    }
    // A freed slot releases a `clone` sleeping on table pressure early.
    wait::SLOT.notify_all();
    Some((index, status, signal))
}
