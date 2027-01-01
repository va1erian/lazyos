//! The scheduling calls around `sched_setattr` ([`super::schedattr`], which has
//! the rules): `sched_setscheduler`, `sched_setparam` and their readers,
//! `setpriority`, `getpriority`, the processor mask and the time slice.
//!
//! Every change goes through [`schedattr::apply`], or for a nice value alone
//! through [`schedattr::renice`] beside it, which goes by the same rules. What differs from Linux follows from those rules:
//!
//! * without privilege only tasks of the caller's own process can be changed;
//!   `setpriority` on a group or a user changes those and answers `EPERM` for
//!   the others;
//! * there are no real-time policies to give. Their priorities are 1 to 99, as
//!   a program must name one of them to be told `EPERM`.
//!
//! Programs see one processor, so the only mask is that one.

use crate::ipc::credentials::{self, Whose};
use crate::task::{self, nice, SchedGroup};
use crate::user_ptr;

use super::errno::{err, EFAULT, EINVAL, EPERM, ESRCH};
use super::schedattr::{self, Reset, SchedChange};

/// `SCHED_RESET_ON_FORK`, ORed into a policy.
const RESET_ON_FORK: u32 = 0x4000_0000;

const PRIO_PROCESS: i32 = 0;
const PRIO_PGRP: i32 = 1;
const PRIO_USER: i32 = 2;

/// `sched_setscheduler(pid, policy, param)`.
pub(super) fn sys_sched_setscheduler(pid: u64, policy: u64, param: u64) -> u64 {
    let policy = policy as u32;
    if (policy as i32) < 0 {
        return err(EINVAL);
    }
    let reset = match policy & RESET_ON_FORK {
        0 => Reset::Clear,
        _ => Reset::Set,
    };
    set(pid, Some(policy & !RESET_ON_FORK), param, reset)
}

/// `sched_setparam(pid, param)`: the policy stays.
pub(super) fn sys_sched_setparam(pid: u64, param: u64) -> u64 {
    set(pid, None, param, Reset::Keep)
}

/// Give `pid` the policy and the priority at `param`; the nice value stays.
fn set(pid: u64, policy: Option<u32>, param: u64, reset: Reset) -> u64 {
    if param == 0 || pid > schedattr::PID_MAX {
        return err(EINVAL);
    }
    let Ok(priority) = user_ptr::try_read::<u32>(param) else {
        return err(EFAULT);
    };
    let slot = match schedattr::target(pid) {
        Ok(slot) => slot,
        Err(errno) => return errno,
    };
    let change = SchedChange {
        policy,
        nice: None,
        priority,
        reset,
        ..SchedChange::default()
    };
    schedattr::apply(slot, &change).map_or_else(err, |()| 0)
}

/// `sched_getscheduler(pid)`: the policy, with `SCHED_RESET_ON_FORK` ORed in
/// when that flag is on.
pub(super) fn sys_sched_getscheduler(pid: u64) -> u64 {
    let slot = match schedattr::target(pid) {
        Ok(slot) => slot,
        Err(errno) => return errno,
    };
    task::sched_read(slot).map_or(err(ESRCH), |state| {
        let flag = if state.reset_on_fork {
            RESET_ON_FORK
        } else {
            0
        };
        u64::from(u32::from(state.policy) | flag)
    })
}

/// `sched_getparam(pid, param)`: priority 0, as of every task without a
/// real-time policy.
pub(super) fn sys_sched_getparam(pid: u64, param: u64) -> u64 {
    if param == 0 {
        return err(EINVAL);
    }
    if let Err(errno) = schedattr::target(pid) {
        return errno;
    }
    user_ptr::try_write::<i32>(param, 0).map_or(err(EFAULT), |()| 0)
}

/// `sched_get_priority_max(policy)`.
pub(super) fn sys_sched_get_priority_max(policy: u64) -> u64 {
    priority_bound(policy, u64::from(schedattr::MAX_RT_PRIO))
}

/// `sched_get_priority_min(policy)`.
pub(super) fn sys_sched_get_priority_min(policy: u64) -> u64 {
    priority_bound(policy, 1)
}

/// `realtime` for the policies that have priorities, 0 for the others.
fn priority_bound(policy: u64, realtime: u64) -> u64 {
    match policy as u32 {
        schedattr::SCHED_FIFO | schedattr::SCHED_RR => realtime,
        schedattr::SCHED_OTHER
        | schedattr::SCHED_BATCH
        | schedattr::SCHED_IDLE
        | schedattr::SCHED_DEADLINE => 0,
        _ => err(EINVAL),
    }
}

/// `sched_rr_get_interval(pid, interval)`: how long a task runs before another
/// of its importance does, a timer period.
pub(super) fn sys_sched_rr_get_interval(pid: u64, out: u64) -> u64 {
    if let Err(errno) = schedattr::target(pid) {
        return errno;
    }
    let slice = task::NS_PER_TICK;
    super::time::write_timespec(out, slice / 1_000_000_000, slice % 1_000_000_000)
        .map_or(err(EFAULT), |()| 0)
}

/// `sched_setaffinity(pid, len, mask)`: a mask with the one processor programs
/// see is what they have already; any other names none.
pub(super) fn sys_sched_setaffinity(pid: u64, len: u64, mask: u64) -> u64 {
    // Only the lowest bit counts, and it is in the first byte.
    let first = match len as u32 {
        0 => 0,
        _ => match user_ptr::try_read::<u8>(mask) {
            Ok(byte) => byte,
            Err(_) => return err(EFAULT),
        },
    };
    let slot = match schedattr::target(pid) {
        Ok(slot) => slot,
        Err(errno) => return errno,
    };
    if !schedattr::may_change(slot) {
        return err(EPERM);
    }
    if first & 1 == 0 {
        return err(EINVAL);
    }
    0
}

/// `sched_getaffinity(pid, len, mask)`: the one processor programs see. The
/// kernel's call answers how many bytes it wrote. As on Linux, the room must be
/// whole words, and at least one.
pub(super) fn sys_sched_getaffinity(pid: u64, len: u64, mask: u64) -> u64 {
    const WORD: u32 = core::mem::size_of::<u64>() as u32;
    let len = len as u32;
    if len == 0 || !len.is_multiple_of(WORD) {
        return err(EINVAL);
    }
    if let Err(errno) = schedattr::target(pid) {
        return errno;
    }
    user_ptr::try_write::<u64>(mask, 1).map_or(err(EFAULT), |()| u64::from(WORD))
}

/// The tasks `(which, who)` names.
fn group(which: u64, who: u64) -> Result<SchedGroup, u64> {
    let who = who as u32 as usize;
    match which as i32 {
        PRIO_PROCESS => schedattr::named(who)
            .map(SchedGroup::Task)
            .ok_or(err(ESRCH)),
        PRIO_PGRP if who == 0 => Ok(SchedGroup::Pgrp(task::pgid())),
        PRIO_PGRP => Ok(SchedGroup::Pgrp(who)),
        PRIO_USER if who == 0 => Ok(SchedGroup::User(
            credentials::ids_of(task::current(), Whose::User).real,
        )),
        PRIO_USER => Ok(SchedGroup::User(who as u32)),
        _ => Err(err(EINVAL)),
    }
}

/// Those of `group` the caller may know of.
fn members(group: SchedGroup) -> impl Iterator<Item = usize> {
    let all = task::sched_group(group).into_iter();
    all.filter(|slot| schedattr::in_sight(*slot))
}

/// `setpriority(which, who, level)`. One that is refused does not keep the
/// others from it, and is what the call answers.
pub(super) fn sys_setpriority(which: u64, who: u64, level: u64) -> u64 {
    let group = match group(which, who) {
        Ok(group) => group,
        Err(errno) => return errno,
    };
    let level = (level as i32).clamp(nice::MIN_NICE, nice::MAX_NICE);
    let mut answer = err(ESRCH);
    for slot in members(group) {
        match schedattr::renice(group, slot, level) {
            // It ended meanwhile.
            Err(ESRCH) => {}
            Err(errno) => answer = err(errno),
            Ok(()) if answer == err(ESRCH) => answer = 0,
            Ok(()) => {}
        }
    }
    answer
}

/// `getpriority(which, who)`: the most important of them, as `20 - nice` so that
/// no answer looks like an error.
pub(super) fn sys_getpriority(which: u64, who: u64) -> u64 {
    let group = match group(which, who) {
        Ok(group) => group,
        Err(errno) => return errno,
    };
    let levels = members(group).filter_map(|slot| {
        let state = task::sched_read(slot)?;
        u64::try_from(20 - i32::from(state.nice)).ok()
    });
    levels.max().unwrap_or(err(ESRCH))
}
