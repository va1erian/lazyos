//! Credential stamps against an `execve` that lands between a stamp's verdict
//! and its write (`credentials::before_write` puts it there), stamps and reads
//! by the pid of a process that runs as another thread, and whom the audit ring
//! names for a stamp a thread puts on itself.

use super::*;
use crate::ipc::audit::{self, AuditEvent};
use crate::ipc::credentials::{
    self, before_write, reason, Change, Cred, LabelStamp, TransitionError, Whose, CAP_KILL,
    CAP_SETUID,
};
use crate::ipc::{children, labels};

const APP: &str = "app:org.test.stamps";
const HELPER: &str = "app:org.test.stamps/helper";
const HELPER_PATH: &str = "/system/bin/stamps-helper";

/// The app's label and its helper's, which an `execve` of [`HELPER_PATH`] takes.
fn bound_labels() -> Result<(u32, u32), String> {
    children::reset_for_tests();
    let app = labels::intern(APP).map_err(|e| format!("intern the app: {e:?}"))?;
    let helper = labels::intern(HELPER).map_err(|e| format!("intern the helper: {e:?}"))?;
    children::bind(helper, HELPER_PATH).map_err(|e| format!("bind: {e:?}"))?;
    Ok((app, helper))
}

const fn user(label: u32) -> Cred {
    Cred::new(1000, 1000, CAP_KILL, label, 7)
}

/// What a stamp asks for that keeps `label`: another session, fewer bits.
const fn stamped(label: u32) -> Cred {
    Cred::new(1000, 1000, 0, label, 8)
}

fn enter_helper(slot: usize) {
    let _ = children::enter_on_exec(slot, &[HELPER_PATH]);
}

/// The process's other thread does what `execve` does up to its label.
fn enter_helper_from_a_thread(pid: usize) {
    take_over_from(pid);
    enter_helper(task::family::running_as(pid));
}

/// The process's other thread ends its leader, as the first step of `execve`.
fn take_over_from(pid: usize) {
    let stamper = task::current();
    let member = |slot: &usize| *slot != pid && task::family::process_of(*slot) == pid;
    if let Some(thread) = (1..task::MAX_TASKS).find(member) {
        task::harness::switch_current(thread);
        let _ = task::dethread();
        task::harness::switch_current(stamper);
    }
}

/// `logind` stamps the target with fewer bits.
fn lower(slot: usize) {
    let label = credentials::of(slot).label_id;
    let _ = credentials::transition(task::KERNEL_TASK, slot, stamped(label));
}

fn newest() -> Result<AuditEvent, String> {
    audit::recent(1)
        .first()
        .copied()
        .ok_or_else(|| String::from("nothing was recorded"))
}

/// The stamp was refused for the label, and the ring says so about `target`.
fn refused(what: &str, got: Result<Cred, TransitionError>, target: usize) -> Result<(), String> {
    check!(
        !before_write::clear(),
        "{what}: the stamp never got to its write"
    );
    check!(
        got == Err(TransitionError::LabelLocked),
        "{what}: {got:?} instead of a refusal"
    );
    let event = newest()?;
    check!(
        !event.allow
            && event.reason_code == reason::TRANSITION_LABEL_LOCKED
            && event.txn_id == target as u64,
        "{what}: recorded as {event:?}"
    );
    Ok(())
}

/// A label that an `execve` narrows after a stamp was judged stays narrow, for a
/// process, one that goes on as another thread and a stamp with a stale label.
/// An `execve` in turn does not undo a stamp that landed while it was judged.
pub fn narrower_label_stays() -> Result<(), String> {
    let kernel = task::KERNEL_TASK;
    let g = group(0)?;
    let pid = g.leader;
    let (app, helper) = bound_labels()?;
    task::harness::switch_current(kernel);
    credentials::set(pid, user(app));
    before_write::once(enter_helper);
    let got = credentials::transition(kernel, pid, stamped(app));
    refused("execve meanwhile", got, pid)?;
    check!(
        credentials::of(pid) == user(helper),
        "the stamp wrote something: {:?}",
        credentials::of(pid)
    );
    // The caller read the label before the `execve`.
    let rule = LabelStamp::Keep { current: app };
    let got = credentials::transition_with(kernel, pid, stamped(app), rule);
    refused("a stale label", got, pid)?;
    // Nothing is stuck: a stamp that knows the new label lands.
    let got = credentials::transition(kernel, pid, stamped(helper));
    check!(got == Ok(stamped(helper)), "the next stamp: {got:?}");

    // The other way round: the `execve` copied an identity since lowered.
    credentials::set(pid, user(app));
    before_write::once(lower);
    let got = children::enter_on_exec(pid, &[HELPER_PATH]);
    check!(
        !before_write::clear() && got == Err(TransitionError::LabelLocked),
        "an execve over a stamp: {got:?}"
    );
    check!(
        credentials::of(pid) == stamped(app),
        "the execve undid the stamp: {:?}",
        credentials::of(pid)
    );
    // Nor does one the task puts on itself to keep what it had.
    let service = Cred::new(1000, 1000, CAP_SETUID | CAP_KILL, app, 7);
    credentials::set(pid, service);
    before_write::once(lower);
    let got = credentials::transition(
        pid,
        pid,
        Cred {
            session: 9,
            ..service
        },
    );
    refused("a stamp on itself", got, pid)?;
    check!(
        credentials::of(pid) == stamped(app),
        "the capabilities came back: {:?}",
        credentials::of(pid)
    );

    // A thread's `execve` ends the leader in between: its label counts.
    let g = group(1)?;
    let (pid, worker) = (g.leader, g.threads[0]);
    task::harness::switch_current(kernel);
    let all = |cred| g.members().iter().for_each(|&s| credentials::set(s, cred));
    all(user(app));
    before_write::once(enter_helper_from_a_thread);
    let got = credentials::transition(kernel, pid, stamped(app));
    refused("a thread's execve", got, pid)?;
    for slot in [pid, worker] {
        check!(
            credentials::of(slot) == user(helper),
            "{slot} is {:?}",
            credentials::of(slot)
        );
    }
    // With the same label as before the stamp reaches the one that runs.
    let g = group(1)?;
    let (pid, worker) = (g.leader, g.threads[0]);
    task::harness::switch_current(kernel);
    for slot in [pid, worker] {
        credentials::set(slot, user(app));
    }
    before_write::once(take_over_from);
    let got = credentials::transition(kernel, pid, stamped(app));
    check!(got == Ok(stamped(app)), "a thread took over: {got:?}");
    for slot in [pid, worker] {
        check!(
            credentials::of(slot) == stamped(app),
            "the stamp missed {slot}"
        );
    }
    children::reset_for_tests();
    fresh()
}

/// Reading a pid is reading the thread the process goes on as, like stamping it.
pub fn read_by_pid() -> Result<(), String> {
    let g = group(1)?;
    let (pid, worker) = (g.leader, g.threads[0]);
    let kernel = task::KERNEL_TASK;
    let (old, new) = (Cred::new(1, 1, 0, 0, 1), Cred::new(2, 2, 0, 0, 2));
    credentials::set(pid, old);
    credentials::set(worker, new);
    check!(
        credentials::read(kernel, pid) == Ok(old) && credentials::read(kernel, worker) == Ok(new),
        "two live threads are not themselves"
    );
    task::harness::switch_current(worker);
    check!(
        credentials::read(worker, pid) == Err(TransitionError::NotPrivileged),
        "a thread read its live leader without the capability"
    );
    check!(task::dethread().is_ok(), "dethread refused");
    // The leader's slot still has what the ended thread had.
    check!(credentials::of(pid) == old, "the leader's slot changed");
    let got = credentials::read(kernel, pid);
    check!(got == Ok(new), "the ended leader was read: {got:?}");
    let got = credentials::read(worker, pid);
    check!(got == Ok(new), "its own pid: {got:?}");
    task::harness::switch_current(kernel);
    let stranger = task::spawn_fork().map_err(to_string)?;
    credentials::set(stranger, Cred::new(2, 2, 0, 0, 2));
    check!(
        credentials::read(stranger, pid) == Err(TransitionError::NotPrivileged),
        "another process read it without the capability"
    );
    credentials::set(stranger, Cred::new(2, 2, CAP_SETUID, 0, 2));
    check!(
        credentials::read(stranger, pid) == Ok(new),
        "the capability does not reach it"
    );
    fresh()
}

/// What a thread does to its own identity is found by its process's pid, while
/// its leader lives and after; a stamp on another task names that one.
pub fn recorded_by_pid() -> Result<(), String> {
    let g = group(1)?;
    let (pid, worker) = (g.leader, g.threads[0]);
    audit::set_trace(false);
    let named = |what: &str, code: u32| -> Result<(), String> {
        let event = newest()?;
        check!(
            event.txn_id == pid as u64 && event.actor_slot == worker && event.reason_code == code,
            "{what}: {event:?}"
        );
        Ok(())
    };
    let round = |when: &str| -> Result<(), String> {
        credentials::set(worker, Cred::ROOT);
        let next = Cred::new(0, 0, CAP_SETUID, 0, 3);
        let got = credentials::transition(worker, worker, next);
        check!(got == Ok(next), "{when}, a stamp: {got:?}");
        named(when, reason::TRANSITION_ALLOWED)?;
        let got = credentials::transition(worker, worker, Cred::ROOT);
        check!(got.is_err(), "{when}, widening: {got:?}");
        named(when, reason::TRANSITION_WIDENING)?;

        let lowered = Change::Each(None, Some(1000), None);
        credentials::change_ids(worker, Whose::User, lowered).map_err(|e| format!("{e:?}"))?;
        credentials::settle(worker);
        named(when, reason::IDS_GAVE_UP_ROOT)?;
        let got = credentials::change_ids(worker, Whose::User, Change::One(0));
        check!(got.is_err(), "{when}, back to root: {got:?}");
        named(when, reason::TRANSITION_NOT_PRIVILEGED)?;
        credentials::set(worker, Cred::ROOT);
        credentials::change_ids(worker, Whose::User, Change::One(1000))
            .map_err(|e| format!("{e:?}"))?;
        named(when, reason::IDS_GAVE_UP_ROOT)
    };
    task::harness::switch_current(worker);
    round("the leader lives")?;
    check!(task::dethread().is_ok(), "dethread refused");
    round("the leader ended")?;
    // By somebody else: the task it was asked for.
    task::harness::switch_current(task::KERNEL_TASK);
    credentials::transition(task::KERNEL_TASK, worker, Cred::new(1000, 1000, 0, 0, 9))
        .map_err(|e| format!("{e:?}"))?;
    let event = newest()?;
    check!(
        event.txn_id == worker as u64 && event.actor_slot == task::KERNEL_TASK,
        "a stamp from outside: {event:?}"
    );
    fresh()
}

/// Thousands of stamps against `execve`s that come before the stamp, between
/// its verdict and its write, and after it, from the leader and from a thread:
/// the helper's label never widens again, every attempt is recorded once, and
/// no slot or frame is left.
pub fn stamp_soak() -> Result<(), String> {
    const ROUNDS: usize = 200;
    const STAMPS: usize = 20;
    fresh()?;
    let (app, helper) = bound_labels()?;
    let kernel = task::KERNEL_TASK;
    let live = || task::process::process_list().len();
    let (slots, frames) = (live(), crate::mem::frame_stats().live());
    for round in 0..ROUNDS {
        let g = soak::group_kept(round % 2)?;
        let pid = g.leader;
        let enter = [enter_helper, enter_helper_from_a_thread][round % 2];
        task::harness::switch_current(kernel);
        for slot in g.members() {
            credentials::set(slot, user(app));
        }
        // The stamp its `execve` comes at, and where it comes in.
        let (at, place) = (round % STAMPS, round / 2 % 3);
        for nth in 0..STAMPS {
            let case = || format!("round {round}.{nth}, place {place}");
            let mut want = if nth < at { app } else { helper };
            let recorded = audit::total();
            match (nth == at, place) {
                (true, 0) => enter(pid),
                (true, 1) => before_write::once(enter),
                (true, _) => want = app,
                _ => {}
            }
            // Every stamp asks for the app's label, as one that missed the
            // `execve` would.
            let got = credentials::transition(kernel, pid, stamped(app));
            check!(!before_write::clear(), "{}: no write", case());
            check!(
                got.is_ok() == (want == app),
                "{}: the stamp is {got:?}",
                case()
            );
            if nth == at && place == 2 {
                enter(pid);
                want = helper;
            }
            let label = credentials::read(kernel, pid).map(|cred| cred.label_id);
            check!(label == Ok(want), "{}: label {label:?}", case());
            let records = 1 + u64::from(nth == at);
            check!(
                audit::total() == recorded + records,
                "{}: {} records",
                case(),
                audit::total() - recorded
            );
        }
        if g.threads.is_empty() {
            task::harness::finish(pid, 0);
        } else {
            reclaim_threads(&g.threads);
        }
        gone(pid)?;
    }
    children::reset_for_tests();
    check!(
        live() == slots && crate::mem::frame_stats().live() <= frames,
        "{slots} slots and {frames} frames became {} and {}",
        live(),
        crate::mem::frame_stats().live()
    );
    Ok(())
}
