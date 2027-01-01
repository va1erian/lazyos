//! Channels: duplex bounded queues and synchronous transactions (issue #66).
//!
//! This is the transport half of `docs/messenger.md` sections 6 and 14: one
//! channel has two endpoints ("sides"), each with a bounded inbox, plus a
//! transaction table that matches a `call` to the `reply` that answers it.
//!
//! ```text
//!   task A                     kernel                      task B
//!   handle side 0  --->  [ side 1 inbox ]  --->  handle side 1
//!                  <---  [ side 0 inbox ]  <---  reply(txn, parcel)
//! ```
//!
//! Endpoints are named by `HandleKind::Channel` handles whose `object_id` packs
//! `(channel_id << 1) | side`. The channel state itself lives in the `CHANNELS`
//! registry, so handle numbers stay small integers and a channel dies only when
//! both endpoints close.
//!
//! Blocking uses the generalized wait queues (issue #57) through one shared
//! `MESSENGER` queue, but wakeups are targeted (issue #338): each endpoint
//! records the tasks parked in `recv` on it, a delivery or close wakes only
//! those, and a reply/cancel/peer death wakes only the transaction's caller.
//! Wakeups stay advisory: a woken task re-checks its own inbox or
//! transaction, so no per-channel queue object is needed. `call` is `begin_call` (register + enqueue; the
//! caller stays runnable) followed by `await_reply` (park and re-check until
//! the outcome is terminal); the
//! split is also what asynchronous completion will build on in #69.
//!
//! Locking: `CHANNELS` is held only for registry mutations and is always
//! released before `MESSENGER` is notified, keeping the queue-then-task lock
//! order documented in `task::wait`. Transfer work (`shared`, handle table) is
//! done either before the channel lock is taken or after it is dropped, so the
//! only nesting is `CHANNELS` -> `REGISTRY`/handle table while a message is
//! queued with its references taken.
//!
//! # Objects (issue #67, `docs/messenger-core-plan.md` 2)
//!
//! A parcel's object list names the kernel objects its body's object fields
//! refer to. A **channel** entry moves: the sender's handle is resolved and
//! closed when the message is queued, and the receiver's table gains a new
//! handle when it takes delivery (`try_recv`/`recv` reports the installed
//! numbers in list order). A sender that still needs the end must duplicate
//! it before sending. A **buffer** entry shares: the message takes one
//! reference to the buffer (the sender keeps its handle and mapping) and
//! delivery installs a receiver-local buffer handle without copying a byte;
//! the receiver maps it on demand with `ipc::shared::map`. Every object needs
//! `TRANSFER` rights, an entry's handle must be of the entry's kind
//! ([`Error::WrongObjectKind`]), and a channel end appears once
//! ([`Error::BadTransfer`]). The kernel knows nothing about byte ranges: a
//! buffer field's offset and length are data the receiving library checks.
//!
//! Replies carry no objects: a reply parcel with any is refused with
//! [`Error::UnsupportedTransfer`].
//!
//! A request carries exactly what its `.midl` method declares (its
//! `Channel<I>`, `Buffer` and `Ring<...>` parameters, issue #516):
//! [`declared`] compares the parcel's kind list with the generated table
//! before anything moves, and refuses any other list with
//! [`Error::UndeclaredObject`]. An unknown interface declares none.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use spin::Mutex;

use libmessenger::{flags, Object, ObjectKind, ParcelView};

use crate::ipc::credentials;
use crate::ipc::handles::{self, rights, HandleKind};
use crate::ipc::shared;
use crate::quota::{self, Resource};
use crate::task::wait::WaitQueue;
use crate::task::{self, WaitKind, WakeReason};

// Split out to keep this file from growing (issue #194): the error type, and
// the kernel-originated posts the device core uses (issue #240).
#[path = "channels_error.rs"]
mod error;
pub use error::Error;
#[path = "channels_kernel.rs"]
mod kernel_post;
#[cfg(lazyos_tests)]
pub use kernel_post::post_into_handle;
pub use kernel_post::{
    close_kernel_side, create_irq_channel, is_irq_channel, post_from_kernel, IRQ_SIDE,
};

mod call;
mod close;
pub mod completion;
mod connect;
pub mod declared;
mod pollstate;
mod reclaim;
mod recv;
mod registry;
mod served;
mod stats;
mod support;
mod txn;
mod types;

pub use call::*;
pub use close::*;
pub use connect::*;
pub use pollstate::{ring, side_state};
pub use recv::*;
use registry::*;
pub use served::{open_served, Serve};
pub use stats::*;
pub use support::split_object_id;
use support::*;
pub use txn::await_reply_now;
#[cfg(lazyos_tests)]
pub use txn::expire_deadlines;
use txn::*;
pub use types::*;

/// Largest number of live channels. A regular uid may hold a quarter of
/// them (`Resource::Channels`), as many as the whole system had before that
/// quota existed.
pub const MAX_CHANNELS: usize = 256;
/// Largest number of messages parked in one endpoint's inbox.
pub const MAX_QUEUE_DEPTH: usize = 64;
/// Largest number of parcel bytes parked in one endpoint's inbox.
pub const MAX_QUEUE_BYTES: usize = 1 << 20;
/// Largest number of outstanding transactions on one channel.
pub const MAX_OUTSTANDING: usize = 64;
/// Largest number of transactions one sender holds on one channel: pending
/// ones and ended ones whose outcome it has not yet collected.
pub const MAX_PENDING_PER_SENDER: u64 = 16;

/// The call deadline that means "poll": answer if the callee can do so in its
/// current service turn, otherwise report `TimedOut` without blocking for
/// long. Equal to the user library's `EXPIRED_DEADLINE`.
///
/// A literally expired deadline cannot express that: the caller would time
/// out inside `await_reply` before the callee ever ran, so the callee's reply
/// was always refused as "caller gone" and a queued event was never delivered
/// (messengerd's topic polls). A poll instead stays open while the callee
/// serves it and ends when the callee comes back to `recv` (see
/// `recv::expire_served_polls`), or after [`POLL_GRACE_TICKS`] if the callee
/// never picks it up.
pub const POLL_DEADLINE: u64 = 1;
/// Longest a poll waits for a callee that has not yet received it (PIT ticks,
/// 100 Hz): a busy or stalled service must not stall its pollers.
pub const POLL_GRACE_TICKS: u64 = 3;
/// Longest a poll stays open once the callee has received it (PIT ticks): the
/// callee gets its whole service turn, however slow, but a callee that wedges
/// mid-request still cannot hold its poller forever. Receipt replaces the
/// grace deadline with this one (`recv::take_locked`).
pub const POLL_SERVICE_TICKS: u64 = 100;

/// Global channel registry, exactly the "pairs of bounded queues" shape of
/// section 14, indexed by the slot every channel and transaction id carries
/// (`registry`, P6.3). Replies are matched by transaction id alone.
static CHANNELS: Mutex<Registry> = Mutex::new(Registry::new());

/// Wait queue for every Messenger blocking operation.
///
/// `WaitKind::Sleep` is the closest existing kind (this issue keeps `task/**`
/// frozen); adding a `WaitKind::Messenger` is a follow-up.
static MESSENGER: WaitQueue = WaitQueue::new(WaitKind::Sleep);

/// Park `me` on the Messenger queue until a wake or `until` (absolute
/// monotonic nanoseconds; `None`: none): the park of a wait set
/// (`ipc::waitset::wait`), whose marks wake with [`wake_parked`]. Call with
/// no lock held.
pub fn park_ns(me: usize, until: Option<u64>) -> crate::task::WakeReason {
    MESSENGER.wait_ns(me, until)
}

/// Wake `slot` if it is parked on the Messenger queue (a wait set's mark, a
/// call's completion). Takes the queue and task-table locks: call with no
/// lock held that those nest under.
pub fn wake_parked(slot: usize) {
    MESSENGER.notify_task(slot);
}

/// Test-only hooks for the kernel suite (issue #62 pattern).
#[cfg(lazyos_tests)]
pub mod harness;

/// Create a channel and open both endpoint handles in the calling task.
///
/// Hand one endpoint to a peer by duplicating its handle and sending the copy
/// as a `Channel<I>` field (the move closes it; see the module docs).
/// Callers that drive both sides themselves (tests, bootstrap) can use the
/// pair directly.
pub fn create() -> Result<(u64, u64), Error> {
    let channel_id = insert_channel(task::current())?;
    let first = match handles::open(HandleKind::Channel, rights::ALL, object_id(channel_id, 0)) {
        Ok(handle) => handle,
        Err(error) => {
            CHANNELS.lock().remove(channel_id);
            return Err(from_handles(error));
        }
    };
    match handles::open(HandleKind::Channel, rights::ALL, object_id(channel_id, 1)) {
        Ok(second) => Ok((first, second)),
        Err(error) => {
            handles::close(first).ok();
            CHANNELS.lock().remove(channel_id);
            Err(from_handles(error))
        }
    }
}

/// Take a registry slot for a fresh channel. A full registry first gives back
/// the ends nobody can reach any more ([`reclaim::reclaim_unreachable`]) and
/// tries once more, so a leak of unreachable channels costs slots only until
/// the next create. The channel is charged to `owner`'s uid
/// (`Resource::Channels`), and a full quota reclaims the same way: a uid's
/// leaks fill its share long before the table. A reclaim walks every handle
/// table, so a quota refusal runs one at most every [`QUOTA_RECLAIM_TICKS`];
/// a uid at its cap cannot repeat the walk at will.
fn insert_channel(owner: usize) -> Result<u64, Error> {
    insert_channel_with(owner, fresh_channel)
}

/// [`insert_channel`] for a channel `build` makes (an interrupt channel marks
/// one side as the kernel's).
fn insert_channel_with(owner: usize, build: impl Fn(u64) -> Channel) -> Result<u64, Error> {
    // The guard is a temporary of its own statement: `reclaim` locks the
    // registry again.
    let first = CHANNELS.lock().insert(owner, &build);
    let result = match first {
        Err(Error::RegistryFull) if reclaim::reclaim_unreachable() > 0 => {
            CHANNELS.lock().insert(owner, &build)
        }
        Err(Error::ChannelQuota) if quota_reclaim_due() && reclaim::reclaim_unreachable() > 0 => {
            CHANNELS.lock().insert(owner, &build)
        }
        other => other,
    };
    if result == Err(Error::ChannelQuota) {
        note_channel_quota(owner);
    }
    result
}

/// Ticks between two reclaims a quota refusal may run (100 ms).
const QUOTA_RECLAIM_TICKS: u64 = 10;
/// The tick from which the next quota refusal may reclaim.
static NEXT_QUOTA_RECLAIM: AtomicU64 = AtomicU64::new(0);

/// Whether a quota refusal may run a reclaim now; takes the turn if so.
fn quota_reclaim_due() -> bool {
    let now = task::ticks();
    if now < NEXT_QUOTA_RECLAIM.load(Ordering::Relaxed) {
        return false;
    }
    NEXT_QUOTA_RECLAIM.store(now + QUOTA_RECLAIM_TICKS, Ordering::Relaxed);
    true
}

/// Refused creates over the channel quota, a line each while it lasts.
static QUOTA_REFUSALS: tracefmt::Budget = tracefmt::Budget::new(20, 1000);

/// Print `MSG:QUOTA:CHANNELS` for a create refused over `owner`'s channel
/// quota: the caller only sees `ENOMEM`, so the log names the uid and what
/// it holds. Call it with no lock held.
fn note_channel_quota(owner: usize) {
    match QUOTA_REFUSALS.charge(task::ticks()) {
        tracefmt::Charge::Deny => return,
        tracefmt::Charge::AllowAfter(n) => {
            crate::trace::line!(tracefmt::Channel::Msg, "QUOTA:SUPPRESSED n={n}");
        }
        tracefmt::Charge::Allow => {}
    }
    let uid = credentials::payer_of(owner);
    crate::trace::line!(
        tracefmt::Channel::Msg,
        "QUOTA:CHANNELS uid={uid} slot={owner} held={} limit={}",
        quota::usage(uid, Resource::Channels),
        quota::limit(uid, Resource::Channels)
    );
}

/// Send a one-way message (section 7.1): enqueue and return immediately.
///
/// Ordering is preserved per sender to this channel and delivery is at most
/// once; a full queue is refused rather than blocking.
pub fn send(handle: u64, parcel_bytes: &[u8]) -> Result<(), Error> {
    send_owned(handle, parcel_bytes.to_vec())
}

/// [`send`] that queues `parcel_bytes` itself instead of a copy (P6.3).
pub fn send_owned(handle: u64, parcel_bytes: Vec<u8>) -> Result<(), Error> {
    let me = task::current();
    let (channel_id, side) = endpoint_of(handle, rights::CALL)?;
    let parcel = validate_parcel(&parcel_bytes)?;
    let (method, parcel_flags) = (parcel.header.method, parcel.header.flags);
    let objects = resolve_objects(&parcel)?;
    let numbers = moved_handles(&parcel);
    let receivers = enqueue(
        channel_id,
        side,
        Queued {
            sender: me,
            origin: SenderId::of(me),
            payer: credentials::payer_of(me),
            method,
            flags: parcel_flags,
            txn: None,
            deadline: None,
            bytes: parcel_bytes,
            objects,
        },
    )?;
    // The message owns the moved references now; the sender's numbers are gone.
    close_moved_handles(&numbers);
    wake_partner(receivers.iter());
    ring(channel_id, 1 - side);
    Ok(())
}

/// Enqueue a message into the peer endpoint's inbox, taking the buffer
/// references it carries and metering the sender.
///
/// Returns the tasks parked in `recv` on that inbox (taken off the endpoint);
/// the caller wakes them with [`wake`] once the registry lock is released.
fn enqueue(channel_id: u64, from_side: usize, message: Queued) -> Result<WaiterSet, Error> {
    let peer = 1 - from_side;
    let mut channels = CHANNELS.lock();
    let channel = find_channel(&mut channels, channel_id)?;
    if channel.endpoints[peer].closed {
        return Err(Error::PeerDied);
    }
    if channel.endpoints[peer].kernel_held {
        return Err(Error::MissingRight);
    }
    let inbox = &channel.endpoints[peer];
    if inbox.inbox.len() >= MAX_QUEUE_DEPTH
        || inbox.queued_bytes.saturating_add(message.bytes.len()) > MAX_QUEUE_BYTES
    {
        channel.drops += 1;
        return Err(Error::QueueFull);
    }
    // Per-uid aggregate (issue #103): the endpoint's own depth/byte caps above
    // remain the first line, and the sender's user must also have room. Charge
    // before taking buffer references so a refusal has nothing to unwind.
    if let Err(error) = charge_queued(message.payer, message.bytes.len()) {
        channel.drops += 1;
        return Err(error);
    }
    // The queue has room: take the message's buffer references so a sender
    // that closes its own handle cannot free frames an in-flight message needs.
    if let Err(error) = retain_objects(&message) {
        release_queued_quota(message.payer, message.bytes.len());
        channel.drops += 1;
        return Err(error);
    }
    let sender = message.sender;
    let bytes = message.bytes.len();
    let endpoint = &mut channel.endpoints[peer];
    endpoint.inbox.push_back(message);
    endpoint.queued_bytes += bytes;
    endpoint.arrivals += 1;
    let receivers = endpoint.waiters.take();
    meter(channel, sender).sent += 1;
    Ok(receivers)
}
