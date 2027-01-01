//! Per-process attributes and hints: `prctl`, the
//! supplementary group list (`getgroups`/`setgroups`), `sched_yield`, the
//! scheduler queries, and `madvise`.
//!
//! Each call either does what Linux does or refuses what it cannot honour
//! (`EINVAL`/`EPERM`); none answers success for an effect that does not happen.

use crate::ipc::credentials::{self, CAP_SETUID};
use crate::task;
use crate::user_ptr;

use super::errno::{err, EFAULT, EINVAL, EPERM, ESRCH};

const PR_SET_PDEATHSIG: u64 = 1;
const PR_GET_PDEATHSIG: u64 = 2;
const PR_GET_DUMPABLE: u64 = 3;
const PR_SET_DUMPABLE: u64 = 4;
const PR_SET_NAME: u64 = 15;
const PR_GET_NAME: u64 = 16;
const PR_GET_TIMERSLACK: u64 = 30;
const PR_SET_TIMERSLACK: u64 = 29;
const PR_SET_NO_NEW_PRIVS: u64 = 38;
const PR_GET_NO_NEW_PRIVS: u64 = 39;

/// `prctl(option, arg2, ...)`.
///
/// * `PR_SET_NAME`/`PR_GET_NAME`: the 16-byte thread name;
/// * `PR_SET_DUMPABLE`/`PR_GET_DUMPABLE`: no core is ever written, so `0`
///   and `1` are both honoured and `GET` reports `1`;
/// * `PR_SET_NO_NEW_PRIVS`/`GET`: recorded and inherited (LazyOS `execve`
///   never grants privileges, so the promise holds trivially);
/// * `PR_SET_PDEATHSIG`/`GET`: the signal (0, the default, or 1..=64) sent to
///   the process when its parent process exits (issue #859; Linux names the
///   parent *thread*, but a parent here is a process). Kept per process (every thread carries it);
///   `fork` clears it and `execve` keeps it;
/// * `PR_SET_TIMERSLACK`/`GET`: the timer is 100 Hz, slack is moot.
///
/// Everything else is `EINVAL`.
pub(super) fn sys_prctl(option: u64, arg2: u64, arg3: u64) -> u64 {
    match option {
        PR_SET_NAME => {
            let mut name = [0u8; 16];
            for (index, byte) in name.iter_mut().take(15).enumerate() {
                match user_ptr::try_read_field::<u8>(arg2, index as u64) {
                    Ok(0) => break,
                    Ok(value) => *byte = value,
                    Err(_) => return err(EFAULT),
                }
            }
            task::linuxstate::with_extras(|extras| extras.comm = name);
            0
        }
        PR_GET_NAME => {
            let (name, _) = task::linuxstate::comm(task::current());
            match user_ptr::try_copy_to(arg2, &name) {
                Ok(()) => 0,
                Err(_) => err(EFAULT),
            }
        }
        PR_GET_DUMPABLE => 1,
        PR_SET_DUMPABLE if arg2 <= 1 => 0,
        PR_SET_NO_NEW_PRIVS if arg2 == 1 && arg3 == 0 => {
            task::linuxstate::with_extras(|extras| extras.no_new_privs = true);
            0
        }
        PR_GET_NO_NEW_PRIVS => {
            u64::from(task::linuxstate::with_extras(|extras| extras.no_new_privs).unwrap_or(false))
        }
        PR_SET_PDEATHSIG if arg2 < task::signal::NSIG as u64 => {
            task::linuxstate::set_pdeathsig(arg2 as u8);
            0
        }
        PR_GET_PDEATHSIG => {
            let sig = task::linuxstate::pdeathsig();
            match user_ptr::try_write::<i32>(arg2, i32::from(sig)) {
                Ok(()) => 0,
                Err(_) => err(EFAULT),
            }
        }
        PR_SET_TIMERSLACK => 0,
        PR_GET_TIMERSLACK => 10_000_000,
        _ => err(EINVAL),
    }
}

/// `getgroups(size, list)`: LazyOS has no supplementary groups, so the list
/// is empty.
pub(super) fn sys_getgroups(size: u64, _list: u64) -> u64 {
    if (size as i32) < 0 {
        return err(EINVAL);
    }
    0
}

/// `setgroups(size, list)`: privileged; only a list LazyOS can represent
/// (empty, or nothing but the caller's own gid) is accepted.
pub(super) fn sys_setgroups(size: u64, list: u64) -> u64 {
    let cred = credentials::of(task::current());
    if !cred.has_cap(CAP_SETUID) {
        return err(EPERM);
    }
    if size > 65536 {
        return err(EINVAL);
    }
    for index in 0..size {
        match user_ptr::try_read_at::<u32>(list, index as usize) {
            Ok(gid) if gid == cred.gid => {}
            Ok(_) => return err(EINVAL),
            Err(_) => return err(EFAULT),
        }
    }
    0
}

/// `sched_yield()`: give the CPU to another runnable task, if any.
pub(super) fn sys_sched_yield() -> u64 {
    task::switch::yield_now();
    0
}

/// `sched_getscheduler(pid)`: the policy `sched_setattr` set (`SCHED_OTHER`
/// unless it was), with `SCHED_RESET_ON_FORK` ORed in when that flag is on.
pub(super) fn sys_sched_getscheduler(pid: u64) -> u64 {
    match super::schedattr::target(pid).map(super::schedattr::policy_of) {
        Ok(Some(policy)) => policy,
        Ok(None) => err(ESRCH),
        Err(errno) => errno,
    }
}

/// `sched_getparam(pid, param)`: priority 0, as for any `SCHED_OTHER` task.
pub(super) fn sys_sched_getparam(pid: u64, param: u64) -> u64 {
    if let Err(errno) = super::schedattr::target(pid) {
        return errno;
    }
    match user_ptr::try_write::<i32>(param, 0) {
        Ok(()) => 0,
        Err(_) => err(EFAULT),
    }
}

/// `sched_get_priority_max/min(policy)`: `SCHED_OTHER`/`BATCH`/`IDLE` have
/// only priority 0; the real-time policies are not offered.
pub(super) fn sys_sched_priority_bound(policy: u64) -> u64 {
    match policy {
        0 | 3 | 5 => 0,
        _ => err(EINVAL),
    }
}

const MADV_NORMAL: u64 = 0;
const MADV_RANDOM: u64 = 1;
const MADV_SEQUENTIAL: u64 = 2;
const MADV_WILLNEED: u64 = 3;
const MADV_DONTNEED: u64 = 4;
const MADV_FREE: u64 = 8;

/// `madvise(addr, len, advice)`.
///
/// The access-pattern hints and the "keep or drop from dumps/huge pages/KSM"
/// family change nothing observable, so they succeed. `MADV_FREE` lets the
/// kernel discard the pages lazily; keeping them is a valid outcome. Only
/// `MADV_DONTNEED` has a contract a program can see (anonymous memory reads
/// back as zeros), and it is implemented by [`super::mem::dontneed`]. Any
/// other advice (`MADV_REMOVE`, `MADV_HWPOISON`, ...) is `EINVAL`.
pub(super) fn sys_madvise(addr: u64, len: u64, advice: u64) -> u64 {
    if !crate::mem::layout::is_page_aligned(addr) {
        return err(EINVAL);
    }
    if addr.checked_add(len).is_none() {
        return err(EINVAL);
    }
    match advice {
        MADV_DONTNEED => super::mem::dontneed(addr, len),
        MADV_NORMAL | MADV_RANDOM | MADV_SEQUENTIAL | MADV_WILLNEED | MADV_FREE => 0,
        // MERGEABLE/UNMERGEABLE, HUGEPAGE/NOHUGEPAGE, DONTDUMP/DODUMP, COLD,
        // PAGEOUT, POPULATE_READ/WRITE are pure hints here. WIPEONFORK (18)
        // is refused: `fork` copies every page.
        12..=17 | 19..=23 => 0,
        _ => err(EINVAL),
    }
}
