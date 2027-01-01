//! The calls around `sched_setattr` (`process::linux::schedcalls`) and how
//! `os.lazy.process.v1` changes the same: who may change what, what one call
//! leaves alone that another set, and a soak of all of them against a model.

use super::schedattr::*;
use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::task::{nice, PriorityClass};
use crate::tests::service_suite::minimal_elf;
use crate::tests::vfs_client::{code, with_services, Direct};
use messenger_generated::os_lazy_process_v1 as wire;

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("compat_sched_setscheduler", setscheduler),
    ("compat_sched_priorities", priorities),
    ("compat_sched_priority_of_groups", groups),
    ("compat_sched_of_a_taken_over_process", taken_over),
    ("compat_sched_of_a_new_program", new_programs),
    ("compat_sched_processor_mask", processors),
    ("compat_sched_service", service),
    ("compat_sched_calls_soak", soak),
];

const GETPRIORITY: u64 = 140;
const SETPRIORITY: u64 = 141;
const SETPARAM: u64 = 142;
const SETSCHEDULER: u64 = 144;
const SETAFFINITY: u64 = 203;
const GETAFFINITY: u64 = 204;

const PRIO_PGRP: u64 = 1;
const PRIO_USER: u64 = 2;

const RESET: u64 = 0x4000_0000;
const ESRCH: u64 = neg(3);
const EACCES: u64 = neg(13);

fn setscheduler_to(pid: u64, policy: u64, priority: u32) -> u64 {
    sys(SETSCHEDULER, &[pid, policy, &raw const priority as u64])
}

fn setparam(pid: u64, priority: u32) -> u64 {
    sys(SETPARAM, &[pid, &raw const priority as u64])
}

fn setpriority(which: u64, who: u64, level: i32) -> u64 {
    sys(SETPRIORITY, &[which, who, level as u32 as u64])
}

fn getpriority(which: u64, who: u64) -> u64 {
    sys(GETPRIORITY, &[which, who])
}

/// The policy changes, the nice value does not; `sched_setparam` changes
/// neither nor the flag; what cannot be had is refused.
fn setscheduler() -> Result<(), String> {
    scoped(USER, || {
        check!(setattr(0, &attr(OTHER, 4)) == 0, "nice 4");
        let batch = u64::from(BATCH);
        check!(setscheduler_to(0, batch | RESET, 0) == 0, "to BATCH");
        check!(sys(GETSCHEDULER, &[0]) == batch | RESET, "not BATCH");
        check!(getattr(0)?.nice == 4, "the nice value moved");
        check!(setparam(0, 0) == 0, "setparam");
        check!(
            sys(GETSCHEDULER, &[0]) == batch | RESET,
            "setparam changed it"
        );
        check!(setparam(0, 1) == EINVAL, "a priority for BATCH");
        // `sched_setattr` keeps the flag with the policy, too.
        let keep = Attr {
            flags: KEEP_POLICY,
            ..attr(OTHER, 6)
        };
        check!(setattr(0, &keep) == 0, "keep the policy");
        check!(sys(GETSCHEDULER, &[0]) == batch | RESET, "the flag went");
        check!(setscheduler_to(0, batch, 0) == EPERM, "clear the flag");
        for policy in [u64::from(FIFO), u64::from(RR)] {
            check!(setscheduler_to(0, policy, 1) == EPERM, "policy {policy}");
            check!(setscheduler_to(0, policy, 99) == EPERM, "policy {policy}");
            check!(setscheduler_to(0, policy, 0) == EINVAL, "priority 0");
            check!(setscheduler_to(0, policy, 100) == EINVAL, "priority 100");
        }
        for policy in [4, 7, u64::from(u32::MAX), u64::from(DEADLINE)] {
            check!(setscheduler_to(0, policy, 0) == EINVAL, "policy {policy}");
        }
        for pid in [u64::from(u32::MAX), 1 << 32] {
            check!(setscheduler_to(pid, 0, 0) == EINVAL, "pid {pid:#x}");
            check!(setparam(pid, 0) == EINVAL, "pid {pid:#x}");
        }
        let nobody = task::MAX_TASKS as u64;
        check!(setscheduler_to(nobody, 0, 0) == ESRCH, "no such task");
        check!(setparam(nobody, 0) == ESRCH, "no such task");
        for nr in [SETPARAM, 143] {
            check!(sys_checked(nr, &[0, 0]) == EINVAL, "{nr}: no param");
            check!(sys_checked(nr, &[0, 8]) == EFAULT, "{nr}: a bad param");
        }
        check!(sys_checked(SETSCHEDULER, &[0, 0, 8]) == EFAULT, "bad param");
        // What a program names before it is told that it may not.
        for (policy, most, least) in [(0, 0, 0), (1, 99, 1), (2, 99, 1), (3, 0, 0), (6, 0, 0)] {
            check!(sys(146, &[policy]) == most, "most of {policy}");
            check!(sys(147, &[policy]) == least, "least of {policy}");
        }
        check!(
            sys(146, &[4]) == EINVAL && sys(147, &[7]) == EINVAL,
            "no policy"
        );
        let mut slice = [0u64; 2];
        check!(sys(148, &[0, slice.as_mut_ptr() as u64]) == 0, "interval");
        check!(slice == [0, task::NS_PER_TICK], "a slice of {slice:?}");
        check!(
            sys(148, &[nobody, slice.as_mut_ptr() as u64]) == ESRCH,
            "slice"
        );
        check!(sys_checked(148, &[0, 8]) == EFAULT, "slice at 8");
        Ok(())
    })
}

/// `setpriority` and `getpriority` of one task.
fn priorities() -> Result<(), String> {
    scoped(USER, || {
        check!(getpriority(0, 0) == 20, "nice 0");
        check!(setpriority(0, 0, 3) == 0, "nice 3");
        check!(
            getpriority(0, 0) == 17 && getattr(0)?.nice == 3,
            "not nice 3"
        );
        check!(me_weight() == weight_at(3, false), "the weight");
        check!(setpriority(0, 0, 2) == EACCES, "more important");
        check!(setpriority(0, 0, 3) == 0, "the same");
        check!(setpriority(0, 0, 1000) == 0, "past the end");
        check!(getpriority(0, 0) == 1, "not nice 19");
        check!(setattr(0, &attr(IDLE, 0)) == 0, "IDLE");
        check!(setpriority(0, 0, 19) == 0, "nice 19 of IDLE");
        check!(
            getattr(0)?.policy == IDLE && me_weight() == task::MIN_WEIGHT,
            "it left IDLE"
        );
        for which in [3, u64::from(u32::MAX)] {
            check!(getpriority(which, 0) == EINVAL, "get {which}");
            check!(setpriority(which, 0, 0) == EINVAL, "set {which}");
        }
        for which in 0..3 {
            let who = 1_000_000;
            check!(getpriority(which, who) == ESRCH, "get {which} {who}");
            check!(setpriority(which, who, 0) == ESRCH, "set {which} {who}");
        }
        let stranger = task::spawn_fork().map_err(|error| format!("fork: {error}"))? as u64;
        check!(setpriority(0, stranger, 19) == EPERM, "another process");
        check!(getpriority(0, stranger) == 1, "reading it");
        Ok(())
    })?;
    scoped(ADMIN, || {
        check!(setpriority(0, 0, -1000) == 0, "the most important");
        check!(getpriority(0, 0) == 40, "not nice -20");
        check!(me_weight() == weight_at(-20, false), "the weight");
        Ok(())
    })
}

/// A group and a user name every thread; those that are not the caller's own
/// are left alone and told of.
fn groups() -> Result<(), String> {
    scoped(USER, || {
        in_process(|process, thread| {
            task::harness::set_group(process, process, process);
            task::harness::set_group(thread, process, process);
            let (own, other) = (process as u64, thread as u64);
            check!(setpriority(PRIO_PGRP, 0, 2) == 0, "its own group");
            check!(
                getattr(own)?.nice == 2 && getattr(other)?.nice == 2,
                "not every thread"
            );
            check!(setpriority(PRIO_PGRP, own, 3) == 0, "by number");
            check!(setpriority(0, other, 7) == 0, "one thread");
            check!(getattr(own)?.nice == 3, "the other one moved");
            check!(getpriority(PRIO_PGRP, 0) == 17, "the most important");
            // Another process in the group.
            let stranger = task::spawn_fork().map_err(|error| format!("fork: {error}"))?;
            task::harness::set_group(stranger, process, process);
            check!(setpriority(PRIO_PGRP, 0, 9) == EPERM, "one of another's");
            check!(
                getattr(own)?.nice == 9 && getattr(stranger as u64)?.nice == 3,
                "changed the wrong one"
            );
            // The user's. The kernel task, which has the same id here, is not.
            check!(
                setpriority(PRIO_USER, u64::from(USER.uid), 10) == EPERM,
                "the user"
            );
            check!(
                getattr(own)?.nice == 10 && getattr(other)?.nice == 10,
                "not every thread"
            );
            check!(getpriority(PRIO_USER, 0) == 17, "the most important");
            check!(kernel_nice() == 0, "the kernel task's");
            credentials::set(stranger, Cred::new(2000, 2000, 0, 0, 0));
            check!(getpriority(PRIO_USER, 2000) == 17, "another user's");
            check!(setpriority(PRIO_USER, 2000, 19) == EPERM, "another user's");
            // One that has finished is nobody's.
            task::harness::finish(stranger, 0);
            check!(getpriority(PRIO_USER, 2000) == ESRCH, "a finished one");
            Ok(())
        })
    })
}

fn kernel_nice() -> i8 {
    task::sched_read(task::KERNEL_TASK).map_or(i8::MIN, |state| state.nice)
}

/// A pid names the process after its first thread has ended, and the thread
/// that went on as it after an `execve`.
fn taken_over() -> Result<(), String> {
    scoped(USER, || {
        in_process(|process, thread| {
            let pid = process as u64;
            check!(setpriority(0, pid, 1) == 0, "both there");
            task::harness::switch_current(thread);
            task::harness::finish(process, 0);
            check!(setpriority(0, pid, 2) == 0, "the first has ended");
            check!(getpriority(0, pid) == 18, "the first has ended");
            check!(getattr(thread as u64)?.nice == 0, "the other one moved");
            task::harness::take_over();
            check!(setpriority(0, pid, 7) == 0, "after an execve");
            check!(getattr(thread as u64)?.nice == 7, "the dead one's");
            let idle = u64::from(IDLE);
            check!(setscheduler_to(pid, idle, 0) == 0, "the policy");
            check!(sys(GETSCHEDULER, &[0]) == idle, "the dead one's policy");
            check!(sys(GETSCHEDULER, &[pid]) == idle, "by its pid");
            Ok(())
        })
    })
}

/// A program started by a task of low importance starts with it, native or not:
/// it is no way to get back what the task may not take back.
fn new_programs() -> Result<(), String> {
    scoped(USER, || {
        let elf = minimal_elf();
        let weight = |nice, idle| nice::weight(PriorityClass::Normal.default_weight(), nice, idle);
        let started = || {
            let native = task::spawn_child("native", &elf)?;
            let linux = task::spawn_linux_child("linux", &elf, &["linux"])?;
            Ok::<_, &'static str>([native, linux])
        };
        for (policy, level) in [(OTHER, 0), (BATCH, 12), (IDLE, 0)] {
            let asked = Attr {
                flags: RESET_ON_FORK,
                ..attr(policy, level)
            };
            check!(setattr(0, &asked) == 0, "policy {policy}");
            let kept = getattr(0)?.nice;
            for slot in started()? {
                let (state, got) = task::sched_snapshot(slot).ok_or("gone")?;
                check!(
                    u32::from(state.policy) == policy && i32::from(state.nice) == kept,
                    "policy {policy}: {state:?}"
                );
                check!(!state.reset_on_fork, "the flag was passed on");
                let want = weight(kept, policy == IDLE);
                check!(got == want, "policy {policy}: weight {got}, not {want}");
                task::harness::finish(slot, 0);
            }
            while task::reap_child().is_some() {}
        }
        // A negative value is what the flag keeps from it.
        credentials::set(task::current(), ADMIN);
        let high = Attr {
            flags: RESET_ON_FORK,
            ..attr(OTHER, -9)
        };
        check!(setattr(0, &high) == 0, "nice -9");
        for slot in started()? {
            let seen = task::sched_snapshot(slot).map(|(state, got)| (state.nice, got));
            check!(seen == Some((0, weight(0, false))), "{seen:?}");
            task::harness::finish(slot, 0);
        }
        // One that `execve` puts in the task's place keeps all of it.
        let slot = task::spawn_child_inheriting_fds("native", &elf)
            .map_err(|error| format!("{error:?}"))?;
        let (state, got) = task::sched_snapshot(slot).ok_or("gone")?;
        check!(state.nice == -9 && state.reset_on_fork, "{state:?}");
        check!(got == weight(-9, false), "weight {got} after an execve");
        task::harness::finish(slot, 0);
        while task::reap_child().is_some() {}
        Ok(())
    })
}

/// The one processor programs see can be asked for, and no other.
fn processors() -> Result<(), String> {
    scoped(USER, || {
        let set = |pid: u64, mask: &[u8]| {
            sys(SETAFFINITY, &[pid, mask.len() as u64, mask.as_ptr() as u64])
        };
        check!(set(0, &[1, 0, 0, 0, 0, 0, 0, 0]) == 0, "processor 0");
        check!(set(0, &[0xff; 128]) == 0, "all of them");
        check!(set(0, &[1]) == 0, "a short mask");
        check!(set(0, &[2, 0, 0, 0, 0, 0, 0, 0]) == EINVAL, "processor 1");
        check!(set(0, &[0; 128]) == EINVAL, "none");
        check!(set(0, &[]) == EINVAL, "no mask");
        check!(set(task::MAX_TASKS as u64, &[1]) == ESRCH, "no such task");
        check!(sys_checked(SETAFFINITY, &[0, 8, 8]) == EFAULT, "a bad mask");
        check!(
            sys_checked(GETAFFINITY, &[0, 8, 8]) == EFAULT,
            "a bad place"
        );
        let mut mask = [0u8; 8];
        let at = mask.as_mut_ptr() as u64;
        let nobody = task::MAX_TASKS as u64;
        check!(sys(GETAFFINITY, &[nobody, 8, at]) == ESRCH, "no such task");
        let stranger = task::spawn_fork().map_err(|error| format!("fork: {error}"))? as u64;
        check!(set(stranger, &[1]) == EPERM, "another process");
        check!(sys(GETAFFINITY, &[stranger, 8, at]) == 8, "reading it");
        check!(mask == [1, 0, 0, 0, 0, 0, 0, 0], "{mask:?}");
        Ok(())
    })
}

fn said(error: wire::ClientError) -> String {
    format!("{error:?}")
}

fn scheduling(policy: u32, nice: i32, reset_on_fork: bool) -> wire::Scheduling {
    wire::Scheduling {
        policy,
        nice,
        reset_on_fork,
    }
}

/// The Messenger calls change the same and refuse the same.
fn service() -> Result<(), String> {
    scoped(USER, || {
        with_services(|_| {
            let client = wire::Client::try_connect(Direct).map_err(said)?;
            let batch = scheduling(wire::SCHED_POLICY_BATCH, 3, true);
            client.set_scheduling(0, &batch).map_err(said)?;
            let got = client.get_scheduling(0).map_err(said)?;
            check!(got == batch, "{got:?}");
            check!(
                sys(GETSCHEDULER, &[0]) == u64::from(BATCH) | RESET && getpriority(0, 0) == 17,
                "the calls say something else"
            );
            check!(me_weight() == weight_at(3, false), "the weight");
            check!(setpriority(0, 0, 5) == 0, "setpriority");
            check!(client.get_scheduling(0).map_err(said)?.nice == 5, "not 5");
            let stranger = task::spawn_fork().map_err(|error| format!("fork: {error}"))? as u32;
            let other = || scheduling(wire::SCHED_POLICY_OTHER, 19, true);
            for (what, got, want) in [
                ("lower", code(client.set_scheduling(0, &batch)), 1),
                (
                    "clear the flag",
                    code(client.set_scheduling(0, &scheduling(wire::SCHED_POLICY_BATCH, 5, false))),
                    1,
                ),
                (
                    "no policy",
                    code(client.set_scheduling(0, &scheduling(3, 5, true))),
                    22,
                ),
                (
                    "a stranger",
                    code(client.set_scheduling(stranger, &other())),
                    1,
                ),
                ("nobody", code(client.set_scheduling(u32::MAX, &other())), 3),
                ("nobody", code(client.get_scheduling(u32::MAX)), 3),
            ] {
                check!(got == want, "{what} gave {got}, not {want}");
            }
            let got = client.get_scheduling(stranger).map_err(said)?;
            // Its parent had the flag, which is not passed on.
            check!(
                got == scheduling(wire::SCHED_POLICY_BATCH, 5, false),
                "{got:?}"
            );
            client
                .set_scheduling(0, &scheduling(wire::SCHED_POLICY_IDLE, 0, true))
                .map_err(said)?;
            check!(getattr(0)?.nice == 5, "IDLE took a nice value");
            Ok(())
        })
    })
}

fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state >> 20
}

/// Every call that changes something, at random and without privilege, against
/// a model of the rules.
fn soak() -> Result<(), String> {
    let mut seed = 0x0dd5_eed5_0000_0007u64;
    scoped(USER, || {
        let (mut policy, mut level, mut flag) = (OTHER, 0i32, false);
        for round in 0..30_000u32 {
            if round % 64 == 0 {
                task::linuxstate::with_extras(|extras| extras.sched = Default::default());
                (policy, level, flag) = (OTHER, 0, false);
            }
            let new = [OTHER, BATCH, IDLE][(next(&mut seed) % 3) as usize];
            let to = (next(&mut seed) % 44) as i32 - 22;
            let set = next(&mut seed) % 2 == 0;
            let leaves = policy == IDLE && new != IDLE;
            let clears = flag && !set;
            let (got, want) = match next(&mut seed) % 4 {
                0 => {
                    let to = to.clamp(-20, 19);
                    let want = if to < level { EACCES } else { 0 };
                    level = level.max(to);
                    (setpriority(0, 0, to), want)
                }
                1 => (setparam(0, 0), 0),
                2 => {
                    let bit = if set { RESET } else { 0 };
                    let got = setscheduler_to(0, u64::from(new) | bit, 0);
                    let refused = leaves || clears;
                    if !refused {
                        (policy, flag) = (new, set);
                    }
                    (got, if refused { EPERM } else { 0 })
                }
                _ => {
                    let ask = Attr {
                        flags: if set { RESET_ON_FORK } else { 0 },
                        ..attr(new, to)
                    };
                    let to = to.clamp(-20, 19);
                    let refused = leaves || clears || (new != IDLE && to < level);
                    if !refused {
                        (policy, flag) = (new, set);
                        level = if new == IDLE { level } else { to };
                    }
                    (setattr(0, &ask), if refused { EPERM } else { 0 })
                }
            };
            check!(got == want, "round {round}: {got:#x}, not {want:#x}");
            let now = getattr(0)?;
            check!(
                now.policy == policy && now.nice == level && (now.flags == RESET_ON_FORK) == flag,
                "round {round}: {} {} {}, not {policy} {level} {flag}",
                now.policy,
                now.nice,
                now.flags
            );
            check!(getpriority(0, 0) == (20 - level) as u64, "round {round}");
        }
        Ok(())
    })
}
