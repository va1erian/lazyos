//! Channels whose far side the kernel serves
//! (docs/architecture/kernel-services.md).
//!
//! An ordinary service is a task that receives, works with its own rights and
//! replies. Work that must be done with the *caller's* rights has no such
//! place: a task that opened files for others would have to be trusted never
//! to use its own. A kernel service is instead a function run inside the
//! caller's own call, so every check it reaches sees the caller. Nothing is
//! queued and nobody is woken: the request is answered before
//! [`begin_call`](super::begin_call) returns, and the reply waits in the
//! transaction like any other, so `await_reply`, a completion queue and the
//! caps on uncollected replies work unchanged.
//!
//! The service side of such a channel is `kernel_held`: nothing can be sent
//! into it (a one-way message or a moved handle is refused) and no handle
//! names it.

use super::*;

/// A kernel service: the encoded reply parcel to one validated request. Runs
/// in the calling task, with no lock held, and may park.
pub type Serve = fn(&ParcelView<'_>) -> Vec<u8>;

/// The reply every caller must have room for before its request is looked at:
/// a path of `PATH_MAX` bytes and what goes around it. Only a method that
/// changes nothing may answer more, because the rest is charged once the reply
/// is there, and refused then if there is no room.
const REPLY_ROOM: u64 = 8 * 1024;

/// The side of a served channel its clients hold; the kernel has the other.
const CLIENT_SIDE: usize = 0;

/// Create a channel served by `serve`, charged to `owner`; returns the object
/// id of its client side. The caller opens a handle to it or removes it.
fn create_served(owner: usize, serve: Serve) -> Result<u64, Error> {
    let id = insert_channel_with(owner, |id| {
        let mut channel = fresh_channel(id);
        let service = &mut channel.endpoints[1 - CLIENT_SIDE];
        service.kernel_held = true;
        service.serve = Some(serve);
        channel
    })?;
    Ok(object_id(id, CLIENT_SIDE))
}

/// Open the client side of a new channel served by `serve` in `slot`'s table.
pub fn open_served(slot: usize, serve: Serve, rights: u32) -> Result<u64, Error> {
    let object = create_served(slot, serve)?;
    handles::open_for_task(slot, HandleKind::Channel, rights, object).map_err(|error| {
        CHANNELS.lock().remove(split_object_id(object).0);
        from_handles(error)
    })
}

/// The service behind the client side `object`, if the kernel serves it.
pub(super) fn service_of(object: u64) -> Option<Serve> {
    let (channel_id, side) = split_object_id(object);
    CHANNELS.lock().get(channel_id)?.endpoints[1 - side].serve
}

/// Answer the request `parcel_bytes` of the current task on `channel_id` with
/// `serve` and leave the reply in transaction `txn_id`, ended. The caller
/// checked the caps on the task's transactions; only this task can add to
/// them, so they still hold afterwards.
pub(super) fn answer(
    channel_id: u64,
    side: usize,
    txn_id: u64,
    serve: Serve,
    parcel: &ParcelView<'_>,
) -> Result<u64, Error> {
    // No kernel service takes an object, and nothing here would release one.
    if parcel.object_count() != 0 {
        return Err(Error::UnsupportedTransfer);
    }
    let me = task::current();
    let uid = credentials::of(me).uid;
    // Room for any reply is taken before the service runs: a call refused for
    // its quota must not have done its work.
    quota::charge(uid, Resource::QueueBytes, REPLY_ROOM).map_err(|_| Error::QuotaExceeded)?;
    let reply = serve(parcel);
    let bytes = reply.len() as u64;
    if bytes <= REPLY_ROOM {
        quota::release(uid, Resource::QueueBytes, REPLY_ROOM - bytes);
    } else if quota::charge(uid, Resource::QueueBytes, bytes - REPLY_ROOM).is_err() {
        quota::release(uid, Resource::QueueBytes, REPLY_ROOM);
        return Err(Error::QuotaExceeded);
    }
    {
        let mut channels = CHANNELS.lock();
        // The service may have parked: another thread can have closed the
        // channel meanwhile.
        let Some(channel) = channels.get_mut(channel_id) else {
            quota::release(uid, Resource::QueueBytes, bytes);
            return Err(Error::PeerDied);
        };
        channel.calls += 1;
        let sender = meter(channel, me);
        sender.sent += 1;
        sender.calls += 1;
        channel.replies += 1;
        channel.txns.push(Transaction {
            id: txn_id,
            caller: me,
            caller_side: side,
            callee_side: 1 - side,
            deadline: None,
            poll: false,
            served: false,
            receiver: None,
            state: TxnState::Replied,
            reply,
            // The caller's until collected, as in `reply_owned`.
            charge: Some((uid, bytes)),
        });
    }
    completion::record(me, txn_id);
    Ok(txn_id)
}
