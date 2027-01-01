//! A confined task learns nothing of other processes from the scheduling
//! calls, nor from `os.lazy.process.v1`.

use super::*;

const GETPRIORITY: u64 = 140;
const SETPRIORITY: u64 = 141;
const GETSCHEDULER: u64 = 145;
const PRIO_PROCESS: u64 = 0;
const PRIO_USER: u64 = 2;
const ESRCH: i64 = -3;

fn call(nr: u64, a1: u64, a2: u64, a3: u64) -> i64 {
    process::linux::dispatch_for_test(nr, a1, a2, a3) as i64
}

pub fn own() -> Result<(), String> {
    with_world(|| {
        let label = confine_as_user(RULES, &[])?;
        let plain = Cred::new(USER_CRED.0, USER_CRED.1, 0, 0, 0);
        let confined = Cred::new(USER_CRED.0, USER_CRED.1, 0, label, 0);
        credentials::set(task::KERNEL_TASK, plain);
        let forked = || task::spawn_fork().map_err(|error| format!("fork: {error}"));
        let (one, peer) = (forked()?, forked()?);
        credentials::set(peer, plain);
        credentials::set(one, plain);
        task::harness::switch_current(one);
        let (free, other) = (task::MAX_TASKS as u64 - 1, peer as u64);
        // Anybody else may read it.
        check!(call(GETPRIORITY, PRIO_PROCESS, other, 0) == 20, "plain");
        credentials::set(one, confined);
        let outcome = looks(other, free);
        task::harness::switch_current(task::KERNEL_TASK);
        while task::reap_child().is_some() {}
        outcome
    })
}

/// A process that is there and one that is not look the same.
fn looks(other: u64, free: u64) -> Result<(), String> {
    for pid in [other, free] {
        for (what, got) in [
            ("getpriority", call(GETPRIORITY, PRIO_PROCESS, pid, 0)),
            ("setpriority", call(SETPRIORITY, PRIO_PROCESS, pid, 9)),
            ("sched_getscheduler", call(GETSCHEDULER, pid, 0, 0)),
        ] {
            check!(got == ESRCH, "{what} of {pid} gave {got}");
        }
        let policy = crate::process::linux::scheduling::get(pid as u32);
        check!(policy.is_err(), "the service told {policy:?} of {pid}");
    }
    check!(call(SETPRIORITY, PRIO_USER, 0, 4) == 0, "its own");
    check!(call(GETPRIORITY, PRIO_USER, 0, 0) == 16, "its own");
    check!(call(GETSCHEDULER, 0, 0, 0) == 0, "its own policy");
    Ok(())
}
