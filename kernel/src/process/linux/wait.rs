//! `wait4` and `waitid`: hear what became of a child ([`jobs`]).
//!
//! The `pid` argument selects which children qualify, as on Linux: a positive
//! pid is that child only, `-1` is any child, `0` the caller's process group
//! and `< -1` the group `-pid`. A child killed by a signal is reported as
//! `WIFSIGNALED` with that signal (`wstatus` low 7 bits, the core-dump bit for
//! the signals whose default action dumps core), any other as `WIFEXITED` with
//! its exit code. `WUNTRACED` and `WCONTINUED` also report a child that stopped
//! or went on. `rusage` is the time that the child ran for, and the children it
//! had collected.

use crate::task::cputime::Spent;
use crate::task::jobs::{self, News, NoNews, Want};
use crate::task::signal::SIGCHLD;
use crate::task::{self, ChildFilter};
use crate::user_ptr;

use super::errno::{err, ECHILD, EFAULT, EINTR, EINVAL, ESRCH};
use super::resources::write_rusage;

const WNOHANG: u64 = 1;
/// `wait4`'s `WUNTRACED`, `waitid`'s `WSTOPPED`.
const WSTOPPED: u64 = 2;
const WEXITED: u64 = 4;
const WCONTINUED: u64 = 8;
const WNOWAIT: u64 = 0x0100_0000;
/// `__WNOTHREAD`, `__WALL`, `__WCLONE`: thread-selection modifiers. LazyOS
/// threads are never children, so `__WALL`/`__WCLONE` change nothing.
/// `__WNOTHREAD` (wait only for children of the calling *thread*) is accepted
/// and ignored: every wait covers the children of the whole process, which is
/// what a thread pool that reaps from a dedicated thread needs (issue #859).
const W_THREAD_BITS: u64 = 0x2000_0000 | 0x4000_0000 | 0x8000_0000;

/// The children `pid` names, from the caller's point of view.
fn filter_for(pid: i64) -> ChildFilter {
    match pid {
        -1 => ChildFilter::Any,
        0 => ChildFilter::Group(task::pgid()),
        pid if pid < -1 => ChildFilter::Group(pid.unsigned_abs() as usize),
        pid => ChildFilter::Pid(pid as usize),
    }
}

/// Wait for what `options` name; `None` for a `WNOHANG` call that found nothing.
fn wait_for(filter: ChildFilter, options: u64) -> Result<Option<News>, u64> {
    let want = Want {
        ended: options & WEXITED != 0,
        stopped: options & WSTOPPED != 0,
        continued: options & WCONTINUED != 0,
    };
    let until = (options & WNOHANG != 0).then_some(0);
    jobs::wait_child(filter, want, options & WNOWAIT != 0, until).map_err(|none| match none {
        NoNews::NoChild => err(ECHILD),
        NoNews::Interrupted => err(EINTR),
    })
}

/// `wait4(pid, wstatus, options, rusage)`.
pub(super) fn sys_wait4(pid: u64, status: u64, options: u64, rusage: u64) -> u64 {
    if options & !(WNOHANG | WSTOPPED | WCONTINUED | W_THREAD_BITS) != 0 {
        return err(EINVAL);
    }
    let pid = pid as u32 as i32;
    // No group has its negation for a number.
    if pid == i32::MIN {
        return err(ESRCH);
    }
    match wait_for(filter_for(i64::from(pid)), options | WEXITED) {
        Ok(Some(news)) => {
            let wstatus = news.change.wait_status();
            if status != 0 && user_ptr::try_write::<u32>(status, wstatus).is_err() {
                return err(EFAULT);
            }
            if rusage != 0 && write_rusage(rusage, news.spent).is_err() {
                return err(EFAULT);
            }
            news.pid as u64
        }
        Ok(None) => 0,
        Err(code) => code,
    }
}

/// `waitid(idtype, id, infop, options, rusage)`: `P_ALL`, `P_PID`, `P_PGID`, for
/// at least one of `WEXITED`, `WSTOPPED` and `WCONTINUED`. `WNOWAIT` reports
/// without collecting: a later `wait4`/`waitid` hears the same.
pub(super) fn sys_waitid(idtype: u64, id: u64, infop: u64, options: u64, rusage: u64) -> u64 {
    const P_ALL: u64 = 0;
    const P_PID: u64 = 1;
    const P_PGID: u64 = 2;
    const KINDS: u64 = WEXITED | WSTOPPED | WCONTINUED;
    if options & KINDS == 0 || options & !(KINDS | WNOHANG | WNOWAIT | W_THREAD_BITS) != 0 {
        return err(EINVAL);
    }
    // An `int`.
    let id = id as u32 as i32;
    let filter = match (idtype as u32 as u64, id) {
        (P_ALL, _) => ChildFilter::Any,
        (P_PID, 1..) => ChildFilter::Pid(id as usize),
        (P_PGID, 0) => ChildFilter::Group(task::pgid()),
        (P_PGID, 1..) => ChildFilter::Group(id as usize),
        _ => return err(EINVAL),
    };
    let news = match wait_for(filter, options) {
        Ok(news) => news,
        Err(code) => return code,
    };
    // siginfo_t: si_signo, si_errno, si_code, pad, si_pid, si_uid, si_status.
    let mut info = [0u8; 128];
    if let Some(news) = news {
        let (code, value) = news.change.child_code();
        info[0..4].copy_from_slice(&u32::from(SIGCHLD).to_le_bytes());
        info[8..12].copy_from_slice(&code.to_le_bytes());
        info[16..20].copy_from_slice(&(news.pid as u32).to_le_bytes());
        info[20..24].copy_from_slice(&news.uid.to_le_bytes());
        info[24..28].copy_from_slice(&u32::from(value).to_le_bytes());
    }
    if infop != 0 && user_ptr::try_copy_to(infop, &info).is_err() {
        return err(EFAULT);
    }
    let spent = news.map_or(Spent::default(), |news| news.spent);
    if rusage != 0 && write_rusage(rusage, spent).is_err() {
        return err(EFAULT);
    }
    0
}
