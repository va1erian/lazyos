//! Channel vocabulary: errors, resolved objects, messages, stats and the channel tables.

use super::*;

/// Translate a handle-table error into the channel vocabulary.
pub(super) fn from_handles(error: handles::Error) -> Error {
    match error {
        handles::Error::NoFreeHandle => Error::NoFreeHandle,
        handles::Error::InvalidHandle => Error::InvalidHandle,
        handles::Error::MissingRight => Error::MissingRight,
        handles::Error::BadTask => Error::BadTask,
        // A per-uid handle-quota refusal is the same user-facing condition as
        // the per-process cap (issue #103).
        handles::Error::Quota => Error::NoFreeHandle,
    }
}

/// Translate a shared-buffer error into the channel vocabulary.
pub(super) fn from_shared(error: shared::Error) -> Error {
    match error {
        shared::Error::InvalidHandle | shared::Error::NotFound => Error::InvalidHandle,
        shared::Error::WrongKind => Error::WrongKind,
        shared::Error::MissingRight => Error::MissingRight,
        shared::Error::NoFreeHandle => Error::NoFreeHandle,
        shared::Error::BadTask => Error::BadTask,
        _ => Error::BadTransfer,
    }
}

/// One entry of a parcel's object list, resolved out of the sender's table
/// when the parcel is queued (`docs/messenger-core-plan.md` 3.2). The number
/// in the parcel is only meaningful to the sender; the kernel carries the
/// object identity instead, and the receiver gets a fresh local number. A
/// channel end **moves** (the sender's handle closes once the message is
/// queued); a buffer is **shared** (the message takes one registry
/// reference, the sender keeps its handle and mapping).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Resolved {
    /// What the entry is: a channel end or a shared buffer.
    pub kind: ObjectKind,
    /// Rights the receiver's handle gets (equal to the sender's, which must
    /// include `TRANSFER`).
    pub rights: u32,
    /// Kernel object the handle names (opaque to userspace).
    pub object_id: u64,
}

impl Resolved {
    /// The handle-table kind of the object.
    pub fn handle_kind(self) -> HandleKind {
        match self.kind {
            ObjectKind::Channel => HandleKind::Channel,
            ObjectKind::Buffer => HandleKind::Buffer,
            ObjectKind::Notify => HandleKind::Notify,
        }
    }
}

/// Who sent a message, stamped by the kernel when the message is *queued*:
/// the sender's `uid/gid/label_id/session` and capability bits at that
/// instant (issue #446). A receiver reads it from `recv` (`RECV_SENDER_ID`)
/// instead of looking the sender's slot up later, which needs `CAP_SETUID`
/// and races a slot that exited or was reused. The capability bits let a
/// service gate a method on what the caller may do (phase 1 of
/// `docs/security-hardening-plan.md`); a receiver that offers only
/// [`SenderId::IDENTITY_SIZE`] bytes gets the identity without them.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SenderId {
    pub uid: u32,
    pub gid: u32,
    pub label_id: u32,
    pub session: u64,
    pub caps: u32,
}

impl SenderId {
    /// Bytes `recv` writes for the whole block ([`SenderId::to_bytes`]).
    pub const SIZE: usize = 40;
    /// The first four words alone (no capability bits): the block before
    /// #446, still written to a receiver that offers fewer than
    /// [`SenderId::SIZE`] bytes.
    pub const IDENTITY_SIZE: usize = 32;
    /// The kernel's own posts ([`super::post_from_kernel`]): root, unlabelled,
    /// every capability.
    pub const KERNEL: SenderId = SenderId::of_cred(credentials::Cred::ROOT);

    /// `slot`'s identity right now.
    pub fn of(slot: usize) -> SenderId {
        Self::of_cred(credentials::of(slot))
    }

    /// The snapshot of `cred`.
    pub const fn of_cred(cred: credentials::Cred) -> SenderId {
        SenderId {
            uid: cred.uid,
            gid: cred.gid,
            label_id: cred.label_id,
            session: cred.session,
            caps: cred.caps,
        }
    }

    /// The user ABI block: `uid, gid, label_id, session, caps` as
    /// little-endian `u64` words (`lazyos_sys::msg::SenderId` mirrors it).
    pub fn to_bytes(self) -> [u8; Self::SIZE] {
        let words = [
            self.uid as u64,
            self.gid as u64,
            self.label_id as u64,
            self.session,
            self.caps as u64,
        ];
        let mut bytes = [0u8; Self::SIZE];
        for (chunk, word) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(words) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }

    /// How many bytes of the block a receiver offering `len` bytes gets: all
    /// of it, the identity words alone, or `None` (too small: `EINVAL`).
    pub fn block_len(len: u64) -> Option<usize> {
        if len >= Self::SIZE as u64 {
            Some(Self::SIZE)
        } else if len >= Self::IDENTITY_SIZE as u64 {
            Some(Self::IDENTITY_SIZE)
        } else {
            None
        }
    }
}

/// One queued message: the encoded parcel plus the kernel-side metadata a
/// receiver needs to dispatch or answer it. Its objects are resolved but not
/// yet installed: they become the receiver's handles in [`deliver`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Queued {
    pub(super) sender: usize,
    /// Sender's identity *at queue time*.
    pub(super) origin: SenderId,
    /// Who pays for the message while it is queued (issue #103,
    /// `credentials::payer_of` the sender at queue time), and is given it back
    /// whoever pays for the sender by then.
    pub(super) payer: u32,
    pub(super) method: u32,
    pub(super) flags: u16,
    pub(super) txn: Option<u64>,
    pub(super) deadline: Option<u64>,
    pub(super) bytes: Vec<u8>,
    /// The parcel's object list, resolved, in order.
    pub(super) objects: Vec<Resolved>,
}

/// A delivered message: the encoded parcel plus the objects the receiver now
/// owns, as numbers in the receiving task's handle table. `bytes` still
/// carries the sender's numbers in its object list (the wire form is
/// immutable); `objects` are the ones to use, in the same order.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Message {
    /// Task slot that sent the message (kernel-stamped, never forgeable).
    pub sender: usize,
    /// The sender's identity when it queued the message (kernel-stamped).
    pub origin: SenderId,
    /// Method id from the parcel header, copied out for dispatch.
    pub method: u32,
    /// Parcel header flags.
    pub flags: u16,
    /// The transaction to reply to for a request; `None` for one-way messages.
    pub txn: Option<u64>,
    /// Absolute PIT deadline of the transaction, for the callee's own timeout.
    pub deadline: Option<u64>,
    /// The encoded parcel, stored exactly as it was sent.
    pub bytes: Vec<u8>,
    /// The parcel's objects installed in the receiver's table, in object-list
    /// order: a channel end to receive on, a buffer handle to map on demand
    /// with `ipc::shared::map`.
    pub objects: Vec<u64>,
}

/// Cumulative counters plus live depths, for `msg_stats` and tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Synchronous calls started.
    pub calls: u64,
    /// Replies delivered.
    pub replies: u64,
    /// One-way messages accepted (sent minus calls, from the sender meters).
    pub one_way: u64,
    /// Transactions that hit a real deadline (nobody answered in time).
    pub timeouts: u64,
    /// Non-blocking polls (see [`POLL_DEADLINE`]) that ended unanswered:
    /// "is anything there?" asked and answered "no", not a failure.
    pub polls: u64,
    /// Transactions canceled by their caller.
    pub cancels: u64,
    /// Messages refused or discarded (full queue, dead peer, late reply).
    pub drops: u64,
    /// Messages currently queued on the channel.
    pub queued: u64,
    /// Parcel bytes currently queued on the channel.
    pub queued_bytes: u64,
    /// Transactions currently awaiting a reply.
    pub outstanding: u64,
}

/// One task slot's call counters, from [`slot_totals`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotTotals {
    /// Synchronous calls the task started.
    pub calls: u64,
    /// Its calls that missed a real deadline.
    pub timeouts: u64,
    /// Its polls that ended unanswered.
    pub polls: u64,
}

/// Live registry sizes, for the fabric snapshot (issue #70).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Live channels in the registry.
    pub channels: u64,
    /// Live endpoints (two per channel until both sides close).
    pub endpoints: u64,
}

/// Per-sender metering on one channel (section 6's anti-flood accounting).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SenderMeter {
    /// Task slot of the sender.
    pub slot: usize,
    /// Messages (calls and one-way) this sender enqueued.
    pub sent: u64,
    /// Synchronous calls this sender started.
    pub calls: u64,
    /// Calls still awaiting a reply.
    pub outstanding: u64,
    /// Calls that ended by a real deadline.
    pub timeouts: u64,
    /// Polls that ended unanswered.
    pub polls: u64,
}

/// How a transaction ended. Only [`TxnState::Pending`] accepts a reply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TxnState {
    Pending,
    Replied,
    TimedOut,
    Canceled,
    PeerDied,
}

/// One outstanding synchronous transaction.
pub(super) struct Transaction {
    pub(super) id: u64,
    /// Task slot waiting for the reply.
    pub(super) caller: usize,
    /// Endpoint the caller used (the reply travels back to it).
    pub(super) caller_side: usize,
    /// Endpoint the request was delivered to.
    pub(super) callee_side: usize,
    pub(super) deadline: Option<u64>,
    /// A non-blocking poll ([`POLL_DEADLINE`]): ending unanswered is a
    /// `polls` tick, not a `timeouts` one.
    pub(super) poll: bool,
    /// The callee received this poll: its service-turn bound replaced the
    /// grace deadline, so expiring on it means a wedged callee, a real
    /// `timeouts` tick.
    pub(super) served: bool,
    /// The task that took this request off the callee's inbox (`recv`), kept
    /// so its death can end the call (`forget_task`). `None` while the
    /// request is still queued. A reply is authorized by it or by holding the
    /// callee endpoint ([`call::reply_owned`]).
    pub(super) receiver: Option<usize>,
    pub(super) state: TxnState,
    /// Reply parcel bytes, valid while `state == Replied`.
    pub(super) reply: Vec<u8>,
    /// The caller's user and the reply bytes charged to its queue quota while
    /// the reply waits to be collected (`release_reply_charge`).
    pub(super) charge: Option<(u32, u64)>,
}

/// Task slots parked in `recv` on one endpoint, as a bitset: registering,
/// taking the set for a wake and unregistering never allocate (P6.3).
#[derive(Clone, Copy, Default)]
pub(super) struct WaiterSet([u64; crate::task::slotmask::WORDS]);

impl WaiterSet {
    pub(super) fn insert(&mut self, slot: usize) {
        if let Some(word) = self.0.get_mut(slot / 64) {
            *word |= 1 << (slot % 64);
        }
    }

    pub(super) fn remove(&mut self, slot: usize) {
        if let Some(word) = self.0.get_mut(slot / 64) {
            *word &= !(1 << (slot % 64));
        }
    }

    /// Every registered slot, leaving the set empty.
    pub(super) fn take(&mut self) -> WaiterSet {
        core::mem::take(self)
    }

    pub(super) fn len(&self) -> usize {
        self.0.iter().map(|word| word.count_ones() as usize).sum()
    }

    /// The registered slots, ascending. Visits set bits only: every send and
    /// call wakes through this, usually with an empty set, and a walk of
    /// all [`MAX_TASKS`](crate::task::MAX_TASKS) slots cost each of them
    /// about 1200 cycles once the table grew to 1024 slots.
    pub(super) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        crate::task::slotmask::set_bits(&self.0)
    }
}

/// One side of a channel: a bounded inbox that messages are delivered into.
#[derive(Default)]
pub(super) struct Endpoint {
    pub(super) closed: bool,
    /// Held by the kernel alone, with no handle anywhere: the sending side of
    /// a device interrupt channel (`kernel_post::create_irq_channel`). Nothing
    /// may be sent into it.
    pub(super) kernel_held: bool,
    /// What answers a call into this side, when the kernel itself serves it
    /// (`served`; the side is then `kernel_held` too).
    pub(super) serve: Option<super::Serve>,
    pub(super) inbox: VecDeque<Queued>,
    pub(super) queued_bytes: usize,
    /// Task slots parked in `recv` on this side (issue #338): a delivery or
    /// a close wakes exactly these instead of every Messenger waiter. Each
    /// park registers under the registry lock, a wake takes the whole list,
    /// and a waiter that returns (message, timeout, error) unregisters, so
    /// the list only ever holds tasks currently inside `recv`.
    pub(super) waiters: WaiterSet,
    /// Poll transactions (see [`POLL_DEADLINE`]) this side has received and
    /// not yet finished serving: the receiver's next `recv` on this side
    /// ends any that are still unanswered with `TimedOut`.
    pub(super) serving_polls: Vec<u64>,
    /// Messages ever delivered here: an endpoint descriptor's edge counter
    /// (`pollstate`, issue #667).
    pub(super) arrivals: u64,
}

/// A duplex channel: two endpoints, their transactions, and their meters.
pub(super) struct Channel {
    pub(super) id: u64,
    pub(super) endpoints: [Endpoint; 2],
    pub(super) txns: Vec<Transaction>,
    pub(super) senders: Vec<SenderMeter>,
    pub(super) calls: u64,
    pub(super) replies: u64,
    pub(super) timeouts: u64,
    pub(super) polls: u64,
    pub(super) cancels: u64,
    pub(super) drops: u64,
}
