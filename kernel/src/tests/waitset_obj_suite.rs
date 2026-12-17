//! Wait sets and the kernel's doorbells as notifications (issue #1047,
//! stage E1; docs/architecture/event-rings-and-wait-sets.md).
//!
//! Readiness, controls, quotas and doorbells are checked from the kernel
//! task with waits that only look (a deadline already past). The blocking
//! side and the soak run on a real kernel thread (`waitset_obj_wait.rs`).

use super::notify_suite::{fresh, parcel};
use super::*;
use crate::ipc::channels;
use crate::ipc::notify::{self, PEER_GONE};
use crate::ipc::syscalls::errno;
use crate::ipc::waitset::kernel::{self as doorbells, Kind};
use crate::ipc::waitset::objects::{self, Control, SOURCE_ENDPOINT, SOURCE_FD, SOURCE_NOTIFY};
use crate::ipc::waitset::{self, HANGUP, READABLE};

/// What one look at `set` reports: `(token, events)` pairs, or the errno.
pub(super) fn look(set: u64) -> Result<Vec<(u64, u32)>, i64> {
    objects::set_wait(set, 16, Some(0))
        .map(|ready| ready.iter().map(|r| (r.token, r.events)).collect())
}

pub(super) fn add(set: u64, kind: u32, source: u64, token: u64) -> Result<(), String> {
    objects::set_control(set, Control::Add, kind, source, token, READABLE)
        .map_err(|e| format!("add {token}: {e}"))
}

/// What leaks a test checks: sets, watched endpoints, notifications.
pub(super) fn counts() -> (usize, usize, usize) {
    (
        waitset::live(),
        waitset::watched_endpoints(),
        notify::live(),
    )
}

/// Level-triggered: an item is reported while its source is ready, and not
/// once the caller consumed it; a closed peer is a hang-up.
pub fn waitset_levels() -> Result<(), String> {
    fresh()?;
    let before = counts();
    let set = objects::set_create().map_err(|e| format!("set: {e}"))?;
    let (client, server) = channels::create().map_err(|e| format!("{e:?}"))?;
    let (wait, signal) = objects::notify_create().map_err(|e| format!("notify: {e}"))?;
    add(set, SOURCE_ENDPOINT, server, 10)?;
    add(set, SOURCE_NOTIFY, wait, 20)?;
    check!(
        look(set) == Err(errno::ETIMEDOUT),
        "an idle set reported {:?}",
        look(set)
    );

    channels::send(client, &parcel(Vec::new())?).map_err(|e| format!("{e:?}"))?;
    check!(
        look(set) == Ok(vec![(10, READABLE)]),
        "queued: {:?}",
        look(set)
    );
    check!(
        look(set) == Ok(vec![(10, READABLE)]),
        "not level: {:?}",
        look(set)
    );
    channels::try_recv(server).map_err(|e| format!("{e:?}"))?;
    check!(
        look(set) == Err(errno::ETIMEDOUT),
        "drained: {:?}",
        look(set)
    );

    objects::notify_signal(signal, 1).map_err(|e| format!("signal: {e}"))?;
    check!(
        look(set) == Ok(vec![(20, READABLE)]),
        "signalled: {:?}",
        look(set)
    );
    objects::notify_take(wait, false).map_err(|e| format!("take: {e}"))?;
    check!(look(set) == Err(errno::ETIMEDOUT), "taken: {:?}", look(set));

    // A removed item is not reported; a re-added one is, at once.
    objects::notify_signal(signal, 1).map_err(|e| format!("signal: {e}"))?;
    objects::set_control(set, Control::Remove, 0, 0, 20, 0).map_err(|e| format!("remove: {e}"))?;
    check!(
        look(set) == Err(errno::ETIMEDOUT),
        "removed: {:?}",
        look(set)
    );
    add(set, SOURCE_NOTIFY, wait, 20)?;
    check!(
        look(set) == Ok(vec![(20, READABLE)]),
        "re-added: {:?}",
        look(set)
    );
    objects::notify_take(wait, false).map_err(|e| format!("take: {e}"))?;

    channels::close_endpoint(client).map_err(|e| format!("{e:?}"))?;
    check!(
        look(set) == Ok(vec![(10, HANGUP)]),
        "peer closed: {:?}",
        look(set)
    );
    objects::close_handle(signal).map_err(|e| format!("close: {e}"))?;
    let word = objects::notify_take(wait, true);
    check!(word == Ok(PEER_GONE), "the waiter saw {word:?}");
    check!(
        look(set) == Ok(vec![(10, HANGUP), (20, HANGUP)]),
        "signaller gone: {:?}",
        look(set)
    );

    objects::close_handle(set).map_err(|e| format!("close set: {e}"))?;
    channels::close_endpoint(server).map_err(|e| format!("{e:?}"))?;
    objects::close_handle(wait).map_err(|e| format!("close: {e}"))?;
    check!(counts() == before, "leaked: {:?} -> {:?}", before, counts());
    Ok(())
}

/// Bad controls fail with the documented errno and change nothing.
pub fn waitset_controls() -> Result<(), String> {
    fresh()?;
    let before = counts();
    let set = objects::set_create().map_err(|e| format!("set: {e}"))?;
    let (wait, signal) = objects::notify_create().map_err(|e| format!("notify: {e}"))?;
    let (client, server) = channels::create().map_err(|e| format!("{e:?}"))?;
    add(set, SOURCE_NOTIFY, wait, 1)?;
    let cases = [
        (
            Control::Add,
            SOURCE_NOTIFY,
            wait,
            1,
            errno::EEXIST,
            "a duplicate token",
        ),
        (
            Control::Add,
            SOURCE_NOTIFY,
            signal,
            2,
            errno::EACCES,
            "a signal end",
        ),
        (
            Control::Add,
            SOURCE_ENDPOINT,
            wait,
            2,
            errno::EINVAL,
            "a notify as endpoint",
        ),
        (
            Control::Add,
            SOURCE_NOTIFY,
            server,
            2,
            errno::EINVAL,
            "an endpoint as notify",
        ),
        (
            Control::Add,
            9,
            wait,
            2,
            errno::EINVAL,
            "an unknown source kind",
        ),
        (
            Control::Add,
            SOURCE_FD,
            4096,
            2,
            errno::EBADF,
            "a closed descriptor",
        ),
        (
            Control::Add,
            SOURCE_NOTIFY,
            0xdead,
            2,
            errno::ENOENT,
            "an unknown handle",
        ),
        (
            Control::Modify,
            0,
            0,
            7,
            errno::ENOENT,
            "modify of an unknown token",
        ),
        (
            Control::Remove,
            0,
            0,
            7,
            errno::ENOENT,
            "remove of an unknown token",
        ),
    ];
    for (control, kind, source, token, code, what) in cases {
        let got = objects::set_control(set, control, kind, source, token, READABLE);
        check!(got == Err(code), "{what}: {got:?}, expected {code}");
    }
    let got = objects::set_control(wait, Control::Add, SOURCE_NOTIFY, wait, 3, READABLE);
    check!(
        got == Err(errno::EINVAL),
        "a control on a notification: {got:?}"
    );
    check!(
        waitset::len(object_id(set)?) == Some(1),
        "a refused control changed the set"
    );
    objects::set_control(set, Control::Modify, 0, 0, 1, 0).map_err(|e| format!("modify: {e}"))?;
    objects::close_handle(set).map_err(|e| format!("close: {e}"))?;
    check!(
        look(set) == Err(errno::ENOENT),
        "a closed set was waited on"
    );
    for handle in [wait, signal] {
        objects::close_handle(handle).map_err(|e| format!("close: {e}"))?;
    }
    channels::close_endpoint(client).map_err(|e| format!("{e:?}"))?;
    channels::close_endpoint(server).map_err(|e| format!("{e:?}"))?;
    check!(counts() == before, "leaked: {:?} -> {:?}", before, counts());
    Ok(())
}

pub(super) fn object_id(handle: u64) -> Result<u64, String> {
    crate::ipc::handles::get(handle)
        .map(|entry| entry.object_id)
        .map_err(|e| format!("{e:?}"))
}

/// A set holds at most `waitset_items` items; a task at most
/// `WAITSETS_PER_TASK` sets.
pub fn waitset_limits() -> Result<(), String> {
    fresh()?;
    let before = counts();
    let (wait, signal) = objects::notify_create().map_err(|e| format!("notify: {e}"))?;
    let set = objects::set_create().map_err(|e| format!("set: {e}"))?;
    let items = crate::limits::waitset_items() as u64;
    for token in 0..items {
        add(set, SOURCE_NOTIFY, wait, token)?;
    }
    let got = objects::set_control(set, Control::Add, SOURCE_NOTIFY, wait, items, READABLE);
    check!(
        got == Err(errno::ENOSPC),
        "item {items} was accepted: {got:?}"
    );
    // One signal lists every item; a wait reports at most what fits.
    objects::notify_signal(signal, 1).map_err(|e| format!("signal: {e}"))?;
    let ready = objects::set_wait(set, 8, Some(0)).map_err(|e| format!("wait: {e}"))?;
    check!(ready.len() == 8, "{} reported for room for 8", ready.len());
    let mut sets = vec![set];
    while sets.len() < crate::limits::WAITSETS_PER_TASK {
        sets.push(objects::set_create().map_err(|e| format!("set {}: {e}", sets.len()))?);
    }
    check!(
        objects::set_create() == Err(errno::EMFILE),
        "a set past the per-task limit"
    );
    for handle in sets.into_iter().chain([wait, signal]) {
        objects::close_handle(handle).map_err(|e| format!("close: {e}"))?;
    }
    check!(counts() == before, "leaked: {:?} -> {:?}", before, counts());
    Ok(())
}

/// The kernel's doorbells are notifications: owned by the task they ring
/// for, signalled by the kernel, released when the task goes.
pub fn waitset_doorbells() -> Result<(), String> {
    fresh()?;
    let me = task::current();
    let before = (doorbells::live(), notify::live());
    check!(
        objects::doorbell(99) == Err(errno::EINVAL),
        "an unknown doorbell was opened"
    );
    check!(
        objects::doorbell(Kind::RawInput as u64) == Err(errno::EACCES),
        "a raw input doorbell for a task that is not a consumer"
    );
    let child = objects::doorbell(Kind::Child as u64).map_err(|e| format!("child: {e}"))?;
    let calls = objects::doorbell(Kind::Calls as u64).map_err(|e| format!("calls: {e}"))?;
    let again = objects::doorbell(Kind::Calls as u64).map_err(|e| format!("calls: {e}"))?;
    check!(
        object_id(calls)? == object_id(again)?,
        "two opens made two Calls objects"
    );
    // An open reports once, so a state that predates it is not missed.
    check!(
        objects::notify_take(child, false) == Ok(1),
        "a fresh doorbell is clear"
    );
    objects::notify_take(calls, false).map_err(|e| format!("take: {e}"))?;
    let set = objects::set_create().map_err(|e| format!("set: {e}"))?;
    add(set, SOURCE_NOTIFY, child, 1)?;
    add(set, SOURCE_NOTIFY, calls, 2)?;
    check!(
        look(set) == Err(errno::ETIMEDOUT),
        "idle doorbells: {:?}",
        look(set)
    );
    doorbells::signal(me, Kind::Calls);
    check!(
        look(set) == Ok(vec![(2, READABLE)]),
        "calls: {:?}",
        look(set)
    );
    check!(
        objects::notify_signal(calls, 1) == Err(errno::EACCES),
        "a doorbell's wait end signalled"
    );
    // The task goes: the kernel lets go of its signal ends.
    doorbells::teardown_task(me);
    let word = objects::notify_take(child, false);
    check!(
        word.is_ok_and(|w| w & PEER_GONE != 0),
        "after teardown: {word:?}"
    );
    for handle in [set, child, calls, again] {
        objects::close_handle(handle).map_err(|e| format!("close: {e}"))?;
    }
    let after = (doorbells::live(), notify::live());
    check!(after == before, "doorbells leaked: {before:?} -> {after:?}");
    Ok(())
}

#[path = "waitset_obj_abi.rs"]
mod abi;
#[path = "waitset_obj_wait.rs"]
mod blocking;

pub(super) const CASES: &[(&str, Test)] = &[
    ("ipc_waitset_obj_levels", waitset_levels),
    ("ipc_waitset_obj_controls", waitset_controls),
    ("ipc_waitset_obj_limits", waitset_limits),
    ("ipc_waitset_obj_doorbells", waitset_doorbells),
    ("ipc_waitset_obj_abi", abi::waitset_abi),
    ("ipc_waitset_obj_gone_sources", abi::waitset_gone_sources),
    ("ipc_waitset_obj_wakes", blocking::waitset_wakes),
    ("ipc_waitset_obj_deadline", blocking::waitset_deadline),
    ("ipc_waitset_obj_soak", blocking::waitset_soak),
];
