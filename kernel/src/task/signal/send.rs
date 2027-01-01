//! Sending signals: the `kill`/`tkill`/`tgkill` targeting rules and the
//! permission check every sender goes through (issue #230).
//!
//! POSIX lets a sender signal a process only when its credentials match the
//! target's (or it holds the kill capability). The check lives in
//! [`may_signal`] and is applied by `send_to_slot`, the single sink, so no
//! entry point (pid, tid, group, everyone) can skip it.

use super::{
    send_checked, send_to_slot, send_to_thread, slot_info, Expect, Scope, SigInfo, SignalError,
    SlotList, NSIG, SIGCONT,
};
use crate::ipc::credentials::{self, CAP_KILL};
use crate::mem::AddressSpace;
use crate::task::{family, process, Task, TaskState, KERNEL_TASK, MAX_TASKS, TASKS};

/// The first user task the kernel starts is `init`; `kill(-1)` never reaches
/// it (Linux exempts pid 1 from broadcast signals).
const INIT_TASK: usize = 1;

/// Whether `caller` may send `sig` to `target`.
///
/// Allowed: itself, the kernel task, a target of the same user
/// ([`credentials::same_user`]),
/// a holder of `CAP_KILL`, and `SIGCONT` within one login session (Linux's
/// job-control exception).
pub(super) fn may_signal(caller: usize, target: usize, sig: u8) -> bool {
    if caller == target || caller == KERNEL_TASK {
        return true;
    }
    // A confined label (`ipc::confine`) signals only its own process: its
    // threads share the address space of the caller. The uid rule below is
    // the user's, and a sandbox is not.
    let same_process = match (slot_info(caller), slot_info(target)) {
        (Some((mine, _)), Some((theirs, _))) => mine == theirs,
        _ => false,
    };
    if !crate::ipc::confine::may_signal(caller, same_process) {
        return false;
    }
    let sender = credentials::of(caller);
    let victim = credentials::of(target);
    if sender.has_cap(CAP_KILL) || credentials::same_user(caller, target) {
        return true;
    }
    sig == SIGCONT && sender.session != 0 && sender.session == victim.session
}

/// `kill(pid, sig)` with Linux's pid encoding: positive is a pid, 0 is the
/// caller's process group, -1 is every process except init, and other negatives
/// are a process group.
pub fn kill(caller: usize, pid: i64, sig: u8, info: SigInfo) -> Result<(), SignalError> {
    if sig as usize >= NSIG {
        return Err(SignalError::Invalid);
    }
    match pid {
        0 => kill_group(caller, process::pgid_of(caller), sig, info),
        -1 => kill_all(caller, sig, info),
        // `unsigned_abs` keeps `i64::MIN` from overflowing the negation.
        pid if pid < 0 => {
            let pgid =
                usize::try_from(pid.unsigned_abs()).map_err(|_| SignalError::NoSuchProcess)?;
            kill_group(caller, pgid, sig, info)
        }
        pid => {
            let target = usize::try_from(pid).map_err(|_| SignalError::NoSuchProcess)?;
            if target == KERNEL_TASK {
                return if sig == 0 {
                    Ok(())
                } else {
                    Err(SignalError::NotPermitted)
                };
            }
            if slot_info(target).is_none() {
                return Err(SignalError::NoSuchProcess);
            }
            send_to_slot(caller, target, sig, info)
        }
    }
}

/// `tkill(tid, sig)` / `tgkill(tgid, tid, sig)` after the shim validated `tgid`:
/// the signal is queued for thread `tid` alone and delivered on it.
pub fn send_tid(caller: usize, tid: usize, sig: u8, info: SigInfo) -> Result<(), SignalError> {
    if sig as usize >= NSIG {
        return Err(SignalError::Invalid);
    }
    if tid == KERNEL_TASK || slot_info(tid).is_none() {
        return Err(SignalError::NoSuchProcess);
    }
    send_to_thread(caller, tid, sig, info)
}

/// Send to every slot in `targets`, Linux-style: success if any delivery
/// worked, otherwise `EPERM` if any target was off limits, else the last error.
fn send_many(caller: usize, targets: &SlotList, sig: u8, info: SigInfo) -> Result<(), SignalError> {
    let mut delivered = false;
    let mut failure = SignalError::NoSuchProcess;
    for target in targets.iter() {
        match send_to_slot(caller, target, sig, info) {
            Ok(()) => delivered = true,
            Err(SignalError::NotPermitted) => failure = SignalError::NotPermitted,
            Err(error) if failure != SignalError::NotPermitted => failure = error,
            Err(_) => {}
        }
    }
    if delivered {
        Ok(())
    } else {
        Err(failure)
    }
}

/// One slot for each process with a running thread `wanted` holds for (it is
/// given the process's pid too): the leader, or a thread if that has ended. A
/// signal to several processes is one signal to each, not one to each thread.
fn processes(wanted: impl Fn(usize, &Task) -> bool) -> SlotList {
    let mut targets = SlotList::new();
    let mut seen = [false; MAX_TASKS];
    let tasks = TASKS.lock();
    let live = |slot: usize| {
        let task = tasks[slot].as_ref();
        task.filter(|task| task.state != TaskState::Done)
    };
    for slot in 1..MAX_TASKS {
        let pid = family::leader_of(&tasks, slot);
        if seen[pid] || !live(slot).is_some_and(|task| wanted(pid, task)) {
            continue;
        }
        seen[pid] = true;
        targets.push(if live(pid).is_some() { pid } else { slot });
    }
    targets
}

/// `kill(-pgid, sig)`: every process in the group, including the caller's group.
fn kill_group(caller: usize, pgid: usize, sig: u8, info: SigInfo) -> Result<(), SignalError> {
    let targets = processes(|_, task| task.pgid == pgid);
    if targets.is_empty() {
        return Err(SignalError::NoSuchProcess);
    }
    send_many(caller, &targets, sig, info)
}

/// A terminal's own signal (`^C`, `SIGWINCH`, the hang-up) for its
/// foreground group: the kernel sends it to the processes of `pgid` in session
/// `sid` only, each re-checked at delivery ([`Expect`]), so a group id or a
/// slot recycled by another session never receives it.
pub fn kill_terminal_group(pgid: usize, sid: usize, sig: u8) -> Result<(), SignalError> {
    if sig as usize >= NSIG {
        return Err(SignalError::Invalid);
    }
    let expect = Expect { pgid, sid };
    let targets = processes(|_, task| task.pgid == pgid && task.sid == sid);
    let mut delivered = false;
    for target in targets.iter() {
        let info = SigInfo::kernel();
        delivered |=
            send_checked(KERNEL_TASK, target, sig, info, Some(expect), Scope::Process).is_ok();
    }
    if delivered {
        Ok(())
    } else {
        Err(SignalError::NoSuchProcess)
    }
}

/// `kill(-1, sig)`: everything but init, the kernel and the caller's own
/// process (Linux skips the calling thread group so `kill(-1, SIGKILL)` does
/// not take its sender down first).
fn kill_all(caller: usize, sig: u8, info: SigInfo) -> Result<(), SignalError> {
    kill_all_but(caller, sig, info, &[])
}

/// [`kill`]`(-1)` that also leaves alone the processes `spared` name (every
/// thread of the process a listed slot belongs to): the shutdown watchdog
/// keeps the tasks that serve a block provider alive until the filesystems
/// are synced through them (`process::power::watchdog`).
pub fn kill_all_but(
    caller: usize,
    sig: u8,
    info: SigInfo,
    spared: &[usize],
) -> Result<(), SignalError> {
    let caller_aspace = slot_info(caller).map(|(aspace, _)| aspace);
    let spared_aspace: alloc::vec::Vec<AddressSpace> = spared
        .iter()
        .filter_map(|&slot| slot_info(slot).map(|(aspace, _)| aspace))
        .collect();
    let targets = processes(|pid, task| {
        pid > INIT_TASK
            && Some(task.aspace) != caller_aspace
            && !spared_aspace.contains(&task.aspace)
    });
    if targets.is_empty() {
        return Err(SignalError::NoSuchProcess);
    }
    send_many(caller, &targets, sig, info)
}
