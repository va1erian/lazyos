//! `WaitChild`: what became of a child, by the function behind `wait4` and
//! `waitid` ([`jobs::wait_child`]).

use libmessenger::client::Errno;
use libmessenger::server::Fault;

use super::wire;
use crate::arch::time::monotonic_ns;
use crate::task::jobs::{self, Change, NoNews, Want};
use crate::task::ChildFilter;

/// Longest wait of one call, well inside the method's deadline.
const WAIT_MAX_MS: u32 = 10_000;

pub(super) fn wait(
    pid: u32,
    changes: bool,
    keep: bool,
    wait_ms: u32,
) -> Result<wire::ChildNews, Fault> {
    if wait_ms > WAIT_MAX_MS {
        return Err(Fault::refuse(Errno::INVAL, "a wait is 10 s at most"));
    }
    let filter = match pid {
        0 => ChildFilter::Any,
        pid => ChildFilter::Pid(pid as usize),
    };
    let want = Want {
        ended: true,
        stopped: changes,
        continued: changes,
    };
    let end = monotonic_ns().saturating_add(u64::from(wait_ms) * 1_000_000);
    let news = jobs::wait_child(filter, want, keep, Some(end)).map_err(|none| {
        Fault::errno(match none {
            NoNews::NoChild => Errno::CHILD,
            NoNews::Interrupted => Errno::INTR,
        })
    })?;
    let Some(news) = news else {
        let errno = match wait_ms {
            0 => Errno::AGAIN,
            _ => Errno::TIMEDOUT,
        };
        return Err(Fault::errno(errno));
    };
    Ok(wire::ChildNews {
        pid: news.pid as u32,
        user: news.uid,
        change: match news.change {
            Change::Exited(_) => wire::CHILD_CHANGE_EXITED,
            Change::Killed(_) => wire::CHILD_CHANGE_KILLED,
            Change::Stopped(_) => wire::CHILD_CHANGE_STOPPED,
            Change::Continued => wire::CHILD_CHANGE_CONTINUED,
        },
        value: u32::from(news.change.child_code().1),
        time: super::cpu_time_of(news.spent),
    })
}
