//! One subscription's QoS queue and its byte accounting. Every push and pop
//! goes through here so [`Subscription::bytes`] is always what the queues
//! hold; the broker keeps the per-tenant ledger from its changes.
//!
//! A queue never refuses its publisher. When the owner's byte budget has no
//! room for an event, the queue sheds its own oldest events (counted as
//! drops, like any QoS overflow) and, if even an empty queue cannot hold the
//! event, drops the new one.

use alloc::collections::VecDeque;
use messenger_generated::os_lazy_messenger_topics_v1::Event;

use crate::filter::Filter;
use crate::qos::Qos;
use crate::tenant::{Client, Tenant};

/// What one queued event costs the broker: its payload, its topic and a flat
/// allowance for the record itself.
pub fn event_cost(event: &Event) -> usize {
    event.payload.len() + event.topic.len() + EVENT_OVERHEAD
}

/// The flat allowance [`event_cost`] adds for the record itself.
pub const EVENT_OVERHEAD: usize = 64;

/// `total - amount`, loudly: a byte count that goes negative is accounting
/// drift, which fails a debug build (and every host test) instead of being
/// clamped away.
pub(crate) fn take_bytes(total: usize, amount: usize) -> usize {
    match total.checked_sub(amount) {
        Some(left) => left,
        None => {
            debug_assert!(false, "byte accounting underflow: {total} - {amount}");
            0
        }
    }
}

/// One live subscription with its QoS queue and counters. `B` is the owner's
/// doorbell handle (an endpoint in `messengerd`).
pub struct Subscription<B> {
    pub id: u64,
    /// Task slot the subscribing call came from (kernel-stamped): with
    /// [`Subscription::tenant`], who may pull or remove it.
    pub owner: u64,
    /// Whom its queue is charged to; a platform tenant draws on the larger
    /// system budget with the reserve behind it.
    pub tenant: Tenant,
    pub filter: Filter,
    pub qos: Qos,
    /// Events ready for delivery.
    queue: VecDeque<Event>,
    /// Bytes the queue holds ([`event_cost`] of each event).
    pub bytes: usize,
    pub drops: u64,
    pub delivered: u64,
    pub matched: u64,
    /// The owner's doorbell (`Bell`, P7.2): this end of its channel.
    pub bell: Option<B>,
    /// Whether the bell rang since the owner last found the queue empty.
    pub rung: bool,
    /// Re-arm the bell later ([`crate::Broker::unring_later`]).
    pub rearm: bool,
}

impl<B> Subscription<B> {
    /// The client this subscription answers to.
    pub fn client(&self) -> Client {
        Client::new(self.owner, self.tenant)
    }

    pub(crate) fn new(id: u64, client: Client, filter: Filter, qos: Qos) -> Self {
        Subscription {
            id,
            owner: client.slot,
            tenant: client.tenant,
            filter,
            qos,
            queue: VecDeque::new(),
            bytes: 0,
            drops: 0,
            delivered: 0,
            matched: 0,
            bell: None,
            rung: false,
            rearm: false,
        }
    }

    /// Pending events.
    pub fn queued(&self) -> u64 {
        self.queue.len() as u64
    }

    /// The next event, without consuming it: the pop happens in
    /// [`Subscription::retire`] once the reply carrying the event has
    /// reached the subscriber. Borrowed, so a poll does not copy a payload.
    pub fn peek(&self) -> Option<&Event> {
        self.queue.front()
    }

    /// Pop the head when it is event `sequence` (a late commit cannot pop a
    /// newer event).
    pub(crate) fn retire(&mut self, sequence: u64) {
        if self.peek().is_some_and(|event| event.sequence == sequence) {
            self.pop_head();
        }
    }

    /// Every event the queue holds, for the ledger audit.
    #[cfg(test)]
    pub(crate) fn held_events(&self) -> impl Iterator<Item = &Event> {
        self.queue.iter()
    }

    /// Remove the head event; the bytes it held, or 0 when empty.
    fn pop_head(&mut self) -> usize {
        let Some(event) = self.queue.pop_front() else {
            return 0;
        };
        let cost = event_cost(&event);
        self.bytes = take_bytes(self.bytes, cost);
        cost
    }

    /// Queue one event under the subscription's QoS policy. `room` is how
    /// many more bytes the tenant's budget has before this call; the event is
    /// admitted if it fits once the policy's own evictions are counted.
    ///
    /// * `latest`: one slot; a new event replaces the old one (a drop).
    /// * `buffered`: `depth` slots; overflow drops the oldest.
    pub(crate) fn push(&mut self, event: Event, mut room: usize) {
        // `depth` clamps again: a subscription's depth bounds broker memory.
        let depth = self.qos.depth() as usize;
        while self.queue.len() >= depth.max(1) {
            room = room.saturating_add(self.pop_head());
            self.drops += 1;
        }
        if self.make_room(event_cost(&event), &mut room) {
            self.bytes += event_cost(&event);
            self.queue.push_back(event);
        } else {
            self.drops += 1;
        }
    }

    /// Shed the oldest events until `cost` fits `room`; `false` when even an
    /// empty queue has no room for it.
    fn make_room(&mut self, cost: usize, room: &mut usize) -> bool {
        while cost > *room {
            if self.queued() == 0 {
                return false;
            }
            *room = room.saturating_add(self.pop_head());
            self.drops += 1;
        }
        true
    }
}
