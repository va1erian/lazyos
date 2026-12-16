//! Notification objects (issue #1047, stage E0;
//! docs/architecture/event-rings-and-wait-sets.md).
//!
//! Checked from the kernel task through the handle layer the `messenger` ops
//! use (`ipc::waitset::objects`): the sticky word, rights per end, `EPIPE`
//! with no wait end left, `PEER_GONE` when the last signal end goes, an end
//! moving through a channel (and coming back when the message is
//! discarded), and that nothing is left behind after many generations.

use super::*;
use crate::ipc::channels::{self, declared::TEST_INTERFACE};
use crate::ipc::handles::{self, HandleKind};
use crate::ipc::notify::{self, PEER_GONE};
use crate::ipc::syscalls::errno;
use crate::ipc::waitset::{self, objects};
use libmessenger::{flags, Header, Object, Parcel, VERSION};

pub(super) fn fresh() -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    channels::reset();
    handles::reset_for_task(task::current());
    Ok(())
}

fn object_of(handle: u64) -> Result<u64, String> {
    handles::get(handle)
        .map(|entry| entry.object_id)
        .map_err(|e| format!("handle {handle}: {e:?}"))
}

/// A one-way parcel of the test interface carrying `objects`.
pub(super) fn parcel(objects: Vec<Object>) -> Result<Vec<u8>, String> {
    let parcel = Parcel {
        header: Header {
            version: VERSION,
            flags: flags::ONE_WAY,
            interface_id: TEST_INTERFACE,
            method: 1,
            txn_id: 0,
            reply_to: 0,
            deadline_ns: 0,
        },
        body: Vec::new(),
        objects,
    };
    let mut bytes = Vec::new();
    parcel.encode(&mut bytes).map_err(|e| e.message())?;
    Ok(bytes)
}

/// The word is sticky: bits accumulate until taken, a peek leaves them, a
/// take clears them; no bits and the reserved bit are refused.
pub fn notify_word() -> Result<(), String> {
    fresh()?;
    let before = notify::live();
    let (wait, signal) = objects::notify_create().map_err(|e| format!("create: {e}"))?;
    check!(notify::live() == before + 1, "create made no object");
    let take = |peek| objects::notify_take(wait, peek);
    check!(take(false) == Ok(0), "a new word is not 0");
    objects::notify_signal(signal, 0b001).map_err(|e| format!("signal: {e}"))?;
    objects::notify_signal(signal, 0b100).map_err(|e| format!("signal: {e}"))?;
    check!(take(true) == Ok(0b101), "peek gave {:?}", take(true));
    check!(take(true) == Ok(0b101), "a peek cleared the word");
    check!(take(false) == Ok(0b101), "take lost bits");
    check!(take(false) == Ok(0), "take did not clear the word");
    check!(
        objects::notify_signal(signal, 0) == Ok(()),
        "a probe with no bits was refused"
    );
    check!(take(true) == Ok(0), "a probe set bits");
    check!(
        objects::notify_signal(signal, PEER_GONE) == Err(errno::EINVAL),
        "the reserved bit was accepted"
    );
    check!(take(false) == Ok(0), "a refused signal set bits");
    objects::close_handle(wait).map_err(|e| format!("close: {e}"))?;
    objects::close_handle(signal).map_err(|e| format!("close: {e}"))?;
    check!(
        notify::live() == before,
        "closing both ends left the object"
    );
    Ok(())
}

/// Each end does only its own job; a handle of another kind is refused.
pub fn notify_rights() -> Result<(), String> {
    fresh()?;
    let (wait, signal) = objects::notify_create().map_err(|e| format!("create: {e}"))?;
    check!(
        objects::notify_signal(wait, 1) == Err(errno::EACCES),
        "the wait end signalled"
    );
    check!(
        objects::notify_take(signal, false) == Err(errno::EACCES),
        "the signal end took"
    );
    let (a, b) = channels::create().map_err(|e| format!("{e:?}"))?;
    check!(
        objects::notify_signal(a, 1) == Err(errno::EINVAL),
        "a channel was signalled"
    );
    check!(
        objects::notify_take(0xdead, false) == Err(errno::ENOENT),
        "an unknown handle was taken"
    );
    check!(
        objects::close_handle(a) == Err(errno::EINVAL),
        "close_handle closed a channel"
    );
    channels::close_endpoint(a).map_err(|e| format!("{e:?}"))?;
    channels::close_endpoint(b).map_err(|e| format!("{e:?}"))?;
    objects::close_handle(wait).map_err(|e| format!("close: {e}"))?;
    objects::close_handle(signal).map_err(|e| format!("close: {e}"))?;
    Ok(())
}

/// A signal with nobody left to wait fails with `EPIPE`; the waiter sees
/// `PEER_GONE` once the last signal end goes, and keeps its bits.
pub fn notify_peer_gone() -> Result<(), String> {
    fresh()?;
    let before = notify::live();
    let (wait, signal) = objects::notify_create().map_err(|e| format!("create: {e}"))?;
    objects::notify_signal(signal, 2).map_err(|e| format!("signal: {e}"))?;
    objects::close_handle(signal).map_err(|e| format!("close: {e}"))?;
    let word = objects::notify_take(wait, false);
    check!(word == Ok(2 | PEER_GONE), "the waiter saw {word:?}");
    let word = objects::notify_take(wait, false);
    check!(word == Ok(PEER_GONE), "PEER_GONE is not sticky: {word:?}");
    objects::close_handle(wait).map_err(|e| format!("close: {e}"))?;
    check!(notify::live() == before, "the object outlived its ends");

    let (wait, signal) = objects::notify_create().map_err(|e| format!("create: {e}"))?;
    objects::close_handle(wait).map_err(|e| format!("close: {e}"))?;
    check!(
        objects::notify_signal(signal, 1) == Err(errno::EPIPE),
        "a signal with no waiter did not fail with EPIPE"
    );
    check!(
        objects::notify_signal(signal, 0) == Err(errno::EPIPE),
        "a probe did not find the waiter gone"
    );
    objects::close_handle(signal).map_err(|e| format!("close: {e}"))?;
    check!(notify::live() == before, "the object outlived its ends");
    Ok(())
}

/// The signal end moves through a channel: the sender's handle closes, the
/// receiver's signals the same object; a message discarded unread releases
/// the end it carried, which the waiter sees as `PEER_GONE`.
pub fn notify_transfer() -> Result<(), String> {
    fresh()?;
    let before = notify::live();
    let (wait, signal) = objects::notify_create().map_err(|e| format!("create: {e}"))?;
    let id = object_of(wait)?;
    let (client, server) = channels::create().map_err(|e| format!("{e:?}"))?;
    let bytes = parcel(vec![Object::Notify(signal)])?;
    channels::send(client, &bytes).map_err(|e| format!("send: {e:?}"))?;
    check!(
        handles::get(signal).is_err(),
        "the sender kept the moved end"
    );
    check!(
        notify::ends(id) == Some((1, 1)),
        "ends {:?}",
        notify::ends(id)
    );
    let message = channels::try_recv(server)
        .map_err(|e| format!("recv: {e:?}"))?
        .ok_or("nothing queued")?;
    let theirs = *message.objects.first().ok_or("no object delivered")?;
    let entry = handles::get(theirs).map_err(|e| format!("{e:?}"))?;
    check!(
        entry.kind == HandleKind::Notify && entry.object_id == id,
        "delivered {entry:?}"
    );
    objects::notify_signal(theirs, 8).map_err(|e| format!("signal: {e}"))?;
    check!(
        objects::notify_take(wait, false) == Ok(8),
        "the moved end signals another object"
    );

    // Discard: the end rides a message nobody reads.
    let bytes = parcel(vec![Object::Notify(theirs)])?;
    channels::send(client, &bytes).map_err(|e| format!("send: {e:?}"))?;
    channels::close_endpoint(server).map_err(|e| format!("{e:?}"))?;
    channels::close_endpoint(client).map_err(|e| format!("{e:?}"))?;
    waitset::flush_deferred();
    let word = objects::notify_take(wait, false);
    check!(
        word == Ok(PEER_GONE),
        "a discarded end did not go: {word:?}"
    );
    objects::close_handle(wait).map_err(|e| format!("close: {e}"))?;
    check!(notify::live() == before, "the object outlived its ends");
    Ok(())
}

/// A wait end cannot be moved twice in one message; the refused send leaves
/// the sender's handle in place.
pub fn notify_transfer_refusals() -> Result<(), String> {
    fresh()?;
    let (wait, signal) = objects::notify_create().map_err(|e| format!("create: {e}"))?;
    let (client, server) = channels::create().map_err(|e| format!("{e:?}"))?;
    let bytes = parcel(vec![Object::Notify(signal), Object::Notify(signal)])?;
    check!(
        channels::send(client, &bytes).is_err(),
        "one end moved twice in a message"
    );
    check!(handles::get(signal).is_ok(), "a refused send took the end");
    // A doorbell end has no TRANSFER right: it stays the task's own.
    let bell = objects::doorbell(waitset::kernel::Kind::Child as u64)
        .map_err(|e| format!("doorbell: {e}"))?;
    let bytes = parcel(vec![Object::Notify(bell)])?;
    check!(
        channels::send(client, &bytes).is_err(),
        "a doorbell end was moved"
    );
    for handle in [wait, signal, bell] {
        objects::close_handle(handle).map_err(|e| format!("close: {e}"))?;
    }
    channels::close_endpoint(client).map_err(|e| format!("{e:?}"))?;
    channels::close_endpoint(server).map_err(|e| format!("{e:?}"))?;
    Ok(())
}

/// Many generations: create, signal, move, take, close, in every order;
/// no object, handle or end is left behind and stale ids stay dead.
pub fn notify_soak() -> Result<(), String> {
    fresh()?;
    let before = notify::live();
    let (client, server) = channels::create().map_err(|e| format!("{e:?}"))?;
    let mut stale = Vec::new();
    for round in 0..20_000u64 {
        let (wait, signal) = objects::notify_create().map_err(|e| format!("{round}: {e}"))?;
        let id = object_of(wait)?;
        let signal = if round % 3 == 0 {
            let bytes = parcel(vec![Object::Notify(signal)])?;
            channels::send(client, &bytes).map_err(|e| format!("{round}: {e:?}"))?;
            let message = channels::try_recv(server)
                .map_err(|e| format!("{round}: {e:?}"))?
                .ok_or("nothing queued")?;
            message.objects[0]
        } else {
            signal
        };
        let bits = 1 << (round % 62);
        objects::notify_signal(signal, bits).map_err(|e| format!("{round}: {e}"))?;
        check!(
            objects::notify_take(wait, false) == Ok(bits),
            "round {round}: lost bits"
        );
        if round % 2 == 0 {
            objects::close_handle(wait).map_err(|e| format!("{round}: {e}"))?;
            objects::close_handle(signal).map_err(|e| format!("{round}: {e}"))?;
        } else {
            objects::close_handle(signal).map_err(|e| format!("{round}: {e}"))?;
            objects::close_handle(wait).map_err(|e| format!("{round}: {e}"))?;
        }
        if round % 1000 == 0 {
            stale.push(id);
        }
    }
    check!(
        notify::live() == before,
        "{} objects leaked",
        notify::live() - before
    );
    for id in stale {
        check!(notify::pending(id).is_none(), "stale id {id:#x} is alive");
        check!(notify::signal(id, 1).is_err(), "stale id {id:#x} signalled");
    }
    channels::close_endpoint(client).map_err(|e| format!("{e:?}"))?;
    channels::close_endpoint(server).map_err(|e| format!("{e:?}"))?;
    let left = handles::entries_for_task(task::current())
        .iter()
        .filter(|(_, entry)| entry.kind == HandleKind::Notify)
        .count();
    check!(left == 0, "{left} notification handles leaked");
    Ok(())
}

pub(super) const CASES: &[(&str, Test)] = &[
    ("ipc_notify_word", notify_word),
    ("ipc_notify_rights", notify_rights),
    ("ipc_notify_peer_gone", notify_peer_gone),
    ("ipc_notify_transfer", notify_transfer),
    ("ipc_notify_transfer_refusals", notify_transfer_refusals),
    ("ipc_notify_soak", notify_soak),
];
