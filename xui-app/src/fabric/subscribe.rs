//! A native subscription client for the topics broker (`messengerd`'s
//! `os.lazy.messenger.topics`), built so a GUI can listen without polling
//! (`docs/architecture/event-rings-and-wait-sets.md`).
//!
//! # Most programs use [`Follow`]
//!
//! An xui app or LazyRAD does not drive a [`Subscriber`] itself: it makes a
//! [`Follow`] (or, typed, the generated `subscribe_<topic>` helper over
//! [`Watch`]), and the thread's hub owns the subscriber. Driving the
//! [`Subscriber`] directly is for the Playground's monitor, which needs
//! per-subscription counters.
//!
//! # How events arrive
//!
//! Each subscription owns an **event ring**: memory of this task that the
//! broker writes events into, and a **notification** it signals when it wrote
//! into a ring this side had read empty. Reading an event is a copy out of
//! local memory, never a call: [`Subscriber::drain`] costs nothing when the
//! ring is empty and never waits. A loop that wants to sleep parks on the
//! notifications ([`Subscriber::notify_handles`], or [`wait`] for a hub's
//! follows) beside its other handles, and [`Subscriber::check`] takes a
//! notification's word after a wake.
//!
//! A ring that fills holds the rest at the broker; the drain that makes room
//! sends a one-way `Kick` and the broker writes what it held. Only
//! subscribe, unsubscribe, [`stats`](Subscriber::stats) and that kick reach
//! the broker, so a timer may look at the rings at any rate.
//!
//! # Shape
//!
//! The logic is generic over [`Transport`] (calls, ring memory and
//! notifications); [`SysTransport`] is the real one, a test double stands in
//! for the broker on the host. Errors are negative errno values ([`Errno`]),
//! as everywhere in [`super`]; a broker error field `code` is reported as
//! `-code`.

mod follow;
mod records;
mod transport;
mod wire;

#[cfg(test)]
mod fuzz;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod test_fake;
#[cfg(test)]
mod tests;

pub use follow::{pull, wait, Feed, Follow, FollowError, TopicEvent, Watch};
pub(crate) use follow::{hub_park, hub_woke};
pub use transport::{SysTransport, Transport};

use eventring::{Reader, Ring, DEFAULT_CAPACITY};
use lazyos_sys::msg::objects_kept;
use libmessenger::client::Deadline;
use messenger_generated::os_lazy_messenger_topics_v1 as topics;
use records::{kick, read_errno, ring_bytes};

use super::error::{EINVAL, ENOENT, EPIPE, EPROTO};

/// A negative errno (the module's error currency).
pub type Errno = i64;

/// Most events one [`Subscriber::drain`] returns, whatever `max` asks for.
pub const MAX_DRAIN: usize = 256;
/// Longest filter accepted locally (the broker's own limits are tighter).
const MAX_FILTER_BYTES: usize = 512;
/// Reply buffer: a subscription id, the counters or an error field.
const REPLY_BYTES: usize = 1024;
/// The word bit the kernel sets when the broker's signal end is gone.
const PEER_GONE: u64 = lazyos_sys::msg::NOTIFY_PEER_GONE;

/// A broker-side subscription id (never zero).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct SubId(pub u64);

/// The delivery contract chosen at subscribe time (`idl/topics.midl` `Qos`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Qos {
    /// Only the newest event is kept.
    Latest,
    /// `depth` events are kept; overflow drops the oldest.
    Buffered,
}

impl Qos {
    /// Largest `Buffered` depth the broker accepts.
    pub const MAX_DEPTH: u32 = 64;

    /// The wire value.
    pub const fn code(self) -> u32 {
        match self {
            Qos::Latest => topics::QOS_LATEST,
            Qos::Buffered => topics::QOS_BUFFERED,
        }
    }
}

/// One delivered event: broker metadata plus the publisher's payload parcel,
/// still encoded.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RawEvent {
    /// The topic it was published under.
    pub topic: String,
    /// The publisher's task slot (slots are reused: resolve it now or show `?`).
    pub publisher: u64,
    /// The broker's sequence number.
    pub sequence: u64,
    /// Whether this is a replay of the retained value.
    pub retained: bool,
    /// The payload exactly as the broker holds it.
    pub payload: Vec<u8>,
}

impl RawEvent {
    /// The payload with the bus envelope taken off (`libmessenger::envelope`);
    /// a publisher's own parcel comes back unchanged.
    pub fn unwrapped_payload(&self) -> Vec<u8> {
        libmessenger::envelope::unwrap(&self.payload)
    }
}

/// Delivery counters of one subscription.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct SubStats {
    /// The `Qos` code it was created with.
    pub qos: u32,
    /// The effective queue depth.
    pub depth: u32,
    /// Events queued now.
    pub queued: u64,
    /// Events handed to the subscriber.
    pub delivered: u64,
    /// Events the filter matched.
    pub matched: u64,
    /// Events dropped by the policy or a full queue.
    pub drops: u64,
}

/// The result of one [`Subscriber::drain`]. Events already taken are never
/// lost to an error: they are here even when `error` is set.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Drained {
    /// The events taken, oldest first.
    pub events: Vec<RawEvent>,
    /// The per-call cap was reached before the ring was empty: drain again
    /// soon, no notification will say so.
    pub more: bool,
    /// What ended the drain early: `-EPIPE` once the broker is gone and the
    /// ring is read out, `-EPROTO` for a ring the broker corrupted, or the
    /// kick's error.
    pub error: Option<Errno>,
}

/// One local subscription: its ring, the reader over it, and our end of its
/// notification.
struct Sub {
    id: SubId,
    reader: Reader,
    buffer: u64,
    notify: u64,
}

/// A topics-broker subscriber (see the module docs for how to drive it).
pub struct Subscriber<T: Transport = SysTransport> {
    transport: T,
    subs: Vec<Sub>,
    /// One reply buffer for the client's lifetime.
    reply: Vec<u8>,
}

impl Default for Subscriber<SysTransport> {
    fn default() -> Self {
        Self::new()
    }
}

impl Subscriber<SysTransport> {
    /// A subscriber on the real broker; the name is resolved on the first
    /// call and the endpoint is cached (and released, never closed).
    pub fn new() -> Self {
        Self::with_transport(SysTransport::new())
    }
}

impl<T: Transport> Subscriber<T> {
    /// A subscriber over `transport`.
    pub fn with_transport(transport: T) -> Self {
        Subscriber {
            transport,
            subs: Vec::new(),
            reply: vec![0u8; REPLY_BYTES],
        }
    }

    /// Whether `id` is a subscription this client holds.
    pub fn holds(&self, id: SubId) -> bool {
        self.sub(id).is_some()
    }

    /// The subscriptions this client holds, oldest first.
    pub fn ids(&self) -> Vec<SubId> {
        self.subs.iter().map(|sub| sub.id).collect()
    }

    /// Create a subscription for `filter` (`+` one segment, trailing `#` the
    /// tail) with its ring and notification. `depth` matters for `Buffered`
    /// only and is clamped to `1..=64`. The broker writes the matching
    /// retained values into the ring before it answers.
    pub fn subscribe(&mut self, filter: &str, qos: Qos, depth: u32) -> Result<SubId, Errno> {
        if filter.is_empty() || filter.len() > MAX_FILTER_BYTES {
            return Err(-EINVAL);
        }
        let (buffer, reader) = self.lay_ring()?;
        let (notify, signal) = match self.transport.notify_pair() {
            Ok(ends) => ends,
            Err(code) => {
                drop(reader);
                self.transport.unmap(buffer);
                return Err(code);
            }
        };
        let events = libmessenger::Buffer::whole(buffer, ring_bytes() as u64);
        let made = self
            .send_subscribe(filter, qos, depth, events, signal)
            .and_then(|reply| wire::decode_subscription(&reply))
            // A broker handing out a live id again has lost track of us.
            .and_then(|id| if self.holds(id) { Err(-EPROTO) } else { Ok(id) });
        match made {
            Ok(id) => {
                self.subs.push(Sub {
                    id,
                    reader,
                    buffer,
                    notify,
                });
                Ok(id)
            }
            // `send_subscribe` closed the signal end if it stayed here.
            Err(code) => {
                self.close_parts(reader, buffer, notify);
                Err(code)
            }
        }
    }

    /// Send `Subscribe`; its reply. Owns `signal`: the end moves to the
    /// broker with the request, or is closed here when nothing was queued
    /// ([`lazyos_sys::msg::objects_kept`]); a moved end is never closed,
    /// since its handle number may already name another thread's handle.
    fn send_subscribe(
        &mut self,
        filter: &str,
        qos: Qos,
        depth: u32,
        events: libmessenger::Buffer,
        signal: u64,
    ) -> Result<libmessenger::Parcel, Errno> {
        let encoded = match wire::subscribe_request(filter, qos, depth, events, signal)
            .and_then(|request| wire::encode(&request))
        {
            Ok(encoded) => encoded,
            Err(code) => {
                self.transport.close(signal);
                return Err(code);
            }
        };
        let until = topics::METHOD_SUBSCRIBE_DEADLINE;
        let length = match self.transport.call(&encoded, &mut self.reply, until) {
            Ok(length) => length,
            Err(code) => {
                if objects_kept(code) {
                    self.transport.close(signal);
                }
                return Err(code);
            }
        };
        let bytes = self.reply.get(..length).ok_or(-EPROTO)?;
        wire::parse_reply(bytes)
    }

    /// Map a ring and arm its reader (an armed ring is signalled for the
    /// first event the broker writes, the retained replay included).
    fn lay_ring(&mut self) -> Result<(u64, Reader), Errno> {
        let size = ring_bytes();
        let (buffer, base, mapped) = self.transport.map(size)?;
        let ring = if mapped >= size {
            // SAFETY: `Transport::map` hands out `mapped` (>= `size`) bytes
            // at `base` that stay mapped until `unmap(buffer)`, which runs
            // only after this reader is dropped (`close_parts`); the broker,
            // the only other party, reaches them through the ring's atomics.
            unsafe { Ring::create(base, size, DEFAULT_CAPACITY) }.ok()
        } else {
            None
        };
        match ring {
            Some(ring) => Ok((buffer, Reader::new(ring.consumer()))),
            None => {
                self.transport.unmap(buffer);
                Err(-EINVAL)
            }
        }
    }

    /// Drop a subscription. When the broker call fails the local record
    /// **stays** (forgetting it would leak the broker's queue for good) and
    /// the error is returned, so the caller can retry; the client's `Drop`
    /// also makes one last attempt. A broker that no longer knows the id (it
    /// restarted) has nothing left to drop: that is success.
    pub fn unsubscribe(&mut self, id: SubId) -> Result<(), Errno> {
        let index = self.index(id)?;
        let request = wire::by_id_request(topics::METHOD_UNSUBSCRIBE, id)?;
        match self.exchange(&request, topics::METHOD_UNSUBSCRIBE_DEADLINE) {
            Ok(_) => {}
            Err(code) if code == -ENOENT => {}
            Err(code) => return Err(code),
        }
        let sub = self.subs.remove(index);
        self.close_parts(sub.reader, sub.buffer, sub.notify);
        Ok(())
    }

    /// The broker's counters for `id`. User-driven only, never on a timer.
    pub fn stats(&mut self, id: SubId) -> Result<SubStats, Errno> {
        self.index(id)?;
        let request = wire::by_id_request(topics::METHOD_STATS, id)?;
        let reply = self.exchange(&request, topics::METHOD_STATS_DEADLINE)?;
        wire::decode_stats(&reply)
    }

    /// Take up to `max` events (at most [`MAX_DRAIN`], at least one) out of
    /// `id`'s ring. Never calls the broker but for the one-way kick that
    /// lets it write what a full ring made it hold. A drain that ends with
    /// [`Drained::more`] left the ring unarmed: no notification will come
    /// for what is still in it.
    pub fn drain(&mut self, id: SubId, max: usize) -> Drained {
        let mut out = Drained::default();
        let Subscriber {
            transport, subs, ..
        } = self;
        let Some(sub) = subs.iter_mut().find(|sub| sub.id == id) else {
            out.error = Some(-ENOENT);
            return out;
        };
        let max = max.clamp(1, MAX_DRAIN);
        while out.events.len() < max {
            match sub.reader.next(|| kick(transport, id)) {
                Ok(Some(record)) => out.events.push(RawEvent::from(&record)),
                Ok(None) => return out,
                Err(error) => {
                    out.error = Some(read_errno(error));
                    return out;
                }
            }
        }
        out.more = true;
        out
    }

    /// Take `id`'s notification word: whether the broker signalled since
    /// the last check. One whose broker is gone (its signal end closed) is
    /// read out and then drains with `-EPIPE`.
    pub fn check(&mut self, id: SubId) -> Result<bool, Errno> {
        let Subscriber {
            transport, subs, ..
        } = self;
        let sub = subs.iter_mut().find(|sub| sub.id == id).ok_or(-ENOENT)?;
        let word = transport.take(sub.notify).unwrap_or(PEER_GONE);
        if word & PEER_GONE != 0 {
            sub.reader.hang_up();
        }
        Ok(word != 0)
    }

    /// [`Subscriber::check`] every subscription: the ones to drain now (the
    /// broker signalled, or a kick it refused is to be sent again).
    pub fn ready(&mut self) -> Vec<SubId> {
        let mut ready = Vec::new();
        for id in self.ids() {
            let signalled = self.check(id).unwrap_or(true);
            if signalled || self.sub(id).is_some_and(|sub| sub.reader.kick_owed()) {
                ready.push(id);
            }
        }
        ready
    }

    /// Whether a kick the broker refused (its queue was full) waits to be
    /// sent again: drain within a tick, not on the next notification.
    pub fn kick_owed(&self) -> bool {
        self.subs.iter().any(|sub| sub.reader.kick_owed())
    }

    /// Our end of `id`'s notification: the handle to park on.
    pub fn notify_of(&self, id: SubId) -> Option<u64> {
        self.sub(id).map(|sub| sub.notify)
    }

    /// Our end of every notification, to park on beside the caller's own
    /// handles.
    pub fn notify_handles(&self) -> Vec<u64> {
        self.subs.iter().map(|sub| sub.notify).collect()
    }

    /// Drop a subscription without waiting on the broker: the record, the
    /// ring and the notification go now and the broker is asked once, with
    /// a poll. A broker that misses the request reaps the subscription
    /// itself (its next signal of our closed notification fails), so there
    /// is nothing to retry and no record to keep. The hub's way out for a
    /// removed or lost feed.
    pub fn forget(&mut self, id: SubId) {
        if let Ok(index) = self.index(id) {
            let sub = self.subs.remove(index);
            self.release(sub);
        }
    }

    fn release(&mut self, sub: Sub) {
        let id = sub.id;
        self.close_parts(sub.reader, sub.buffer, sub.notify);
        if let Ok(request) = wire::by_id_request(topics::METHOD_UNSUBSCRIBE, id) {
            if let Ok(encoded) = wire::encode(&request) {
                let _ = self
                    .transport
                    .call(&encoded, &mut self.reply, Deadline::Poll);
            }
        }
    }

    /// Close a subscription's local half: the reader before its memory.
    fn close_parts(&mut self, reader: Reader, buffer: u64, notify: u64) {
        drop(reader);
        self.transport.unmap(buffer);
        self.transport.close(notify);
    }

    /// Forget every subscription without asking the broker (it was restarted
    /// and no longer knows them), releasing the rings and notifications.
    pub fn reset(&mut self) {
        for sub in std::mem::take(&mut self.subs) {
            self.close_parts(sub.reader, sub.buffer, sub.notify);
        }
    }

    fn sub(&self, id: SubId) -> Option<&Sub> {
        self.subs.iter().find(|sub| sub.id == id)
    }

    fn index(&self, id: SubId) -> Result<usize, Errno> {
        self.subs.iter().position(|sub| sub.id == id).ok_or(-ENOENT)
    }

    /// Encode `request`, call, and decode the reply (a broker error field is
    /// an `Err`).
    fn exchange(
        &mut self,
        request: &libmessenger::Parcel,
        until: Deadline,
    ) -> Result<libmessenger::Parcel, Errno> {
        let encoded = wire::encode(request)?;
        let length = self.transport.call(&encoded, &mut self.reply, until)?;
        let bytes = self.reply.get(..length).ok_or(-EPROTO)?;
        wire::parse_reply(bytes)
    }
}

impl<T: Transport> Drop for Subscriber<T> {
    /// Best effort and never blocking: each ring and notification is
    /// released and each subscription unsubscribed with one poll call, so a
    /// window closing does not leave the broker writing for a dead owner.
    /// That call is not retried: the broker also reaps a subscription whose
    /// notification has no waiter left.
    fn drop(&mut self) {
        for sub in std::mem::take(&mut self.subs) {
            self.release(sub);
        }
    }
}
