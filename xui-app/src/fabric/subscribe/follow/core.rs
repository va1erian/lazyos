//! The hub's logic over a [`Subscriber`], with no kernel in it so the host
//! tests drive it against the scripted broker.
//!
//! A thread's [`Core`] makes the subscriptions that are missing
//! ([`Core::connect`]) and reads each feed's ring into its [`Queue`]
//! ([`Core::service`]). Neither waits: a ring is local memory, and the
//! broker is called only to subscribe (and kicked when a full ring made it
//! hold events).

use std::rc::Rc;

use super::super::{Errno, Qos, SubId, Subscriber, Transport, MAX_DRAIN};
use super::{Queue, TopicEvent};

/// Ticks (100 Hz) before a subscription the broker lost, or could not answer
/// for, is made again.
const RETRY_TICKS: u64 = 200;
/// Ticks between two looks at a feed's notification word when no wait woke
/// for it: how soon a window that never parks learns the broker is gone.
const CHECK_TICKS: u64 = 100;

/// A refusal that asking again cannot change: not permitted, access denied,
/// invalid. (Anything else, a broker not yet registered or restarting, is
/// worth another try.)
fn permanent(code: Errno) -> bool {
    matches!(code, -1 | -13 | -22)
}

/// One followed filter.
struct Entry {
    key: u64,
    filter: String,
    qos: Qos,
    depth: u32,
    queue: Rc<Queue>,
    sub: Option<SubId>,
    /// A wait woke for its notification: take the word on the next look.
    woken: bool,
    /// The tick the word is taken anyway.
    check_at: u64,
    /// The last drain stopped at its batch: the ring is not re-armed.
    more: bool,
    /// The earliest tick to try subscribing again.
    retry_at: u64,
    /// The broker refused for good: never asked again.
    refused: bool,
}

/// The subscriber and the feeds it serves.
pub(super) struct Core<T: Transport> {
    pub(super) subscriber: Subscriber<T>,
    entries: Vec<Entry>,
}

impl<T: Transport> Core<T> {
    pub(super) fn new(subscriber: Subscriber<T>) -> Core<T> {
        Core {
            subscriber,
            entries: Vec::new(),
        }
    }

    /// Follow `filter` into `queue`.
    pub(super) fn add(&mut self, key: u64, filter: &str, qos: Qos, depth: u32, queue: Rc<Queue>) {
        self.entries.push(Entry {
            key,
            filter: filter.to_owned(),
            qos,
            depth,
            queue,
            sub: None,
            woken: false,
            check_at: 0,
            more: false,
            retry_at: 0,
            refused: false,
        });
    }

    /// Stop following.
    pub(super) fn remove(&mut self, key: u64) {
        if let Some(at) = self.entries.iter().position(|entry| entry.key == key) {
            let entry = self.entries.remove(at);
            if let Some(id) = entry.sub {
                self.subscriber.forget(id);
            }
        }
    }

    /// Make the subscriptions that are missing, once their time has come.
    pub(super) fn connect(&mut self, now: u64) {
        for entry in &mut self.entries {
            if entry.sub.is_some() || entry.refused || now < entry.retry_at {
                continue;
            }
            match self
                .subscriber
                .subscribe(&entry.filter, entry.qos, entry.depth)
            {
                Ok(id) => {
                    entry.sub = Some(id);
                    entry.check_at = now.saturating_add(CHECK_TICKS);
                    entry.queue.set_subscribed(true);
                }
                Err(code) => {
                    entry.refused = permanent(code);
                    entry.retry_at = now.saturating_add(RETRY_TICKS);
                }
            }
        }
    }

    /// The notification of feed `key`, once it is subscribed.
    #[cfg(test)]
    pub(super) fn notify_of(&self, key: u64) -> Option<u64> {
        let id = self.entries.iter().find(|entry| entry.key == key)?.sub?;
        self.subscriber.notify_of(id)
    }

    /// The notifications of every subscribed feed: what a loop parks on.
    pub(super) fn notifies(&self) -> Vec<u64> {
        self.subscriber.notify_handles()
    }

    /// A wait woke for these notifications: take their words on the next
    /// look.
    pub(super) fn woke(&mut self, notifies: &[u64]) {
        for entry in &mut self.entries {
            let notify = entry.sub.and_then(|id| self.subscriber.notify_of(id));
            if notify.is_some_and(|notify| notifies.contains(&notify)) {
                entry.woken = true;
            }
        }
    }

    /// Whether the hub owes reads no notification will announce (a drain
    /// that stopped at its batch): a loop must look again before it parks.
    pub(super) fn owes(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.sub.is_some() && entry.more)
    }

    /// Whether a kick the broker refused waits to be sent again: park for a
    /// tick at most.
    pub(super) fn kick_owed(&self) -> bool {
        self.subscriber.kick_owed()
    }

    /// Read every ring into its queue (and take the notification words that
    /// are due, which is how a broker that went away is noticed).
    pub(super) fn service(&mut self, now: u64) {
        for entry in &mut self.entries {
            let Some(id) = entry.sub else {
                continue;
            };
            if entry.woken || now >= entry.check_at {
                entry.woken = false;
                entry.check_at = now.saturating_add(CHECK_TICKS);
                let _ = self.subscriber.check(id);
            }
            let drained = self.subscriber.drain(id, MAX_DRAIN);
            entry.more = drained.more;
            entry.queue.push(
                drained
                    .events
                    .iter()
                    .map(|event| TopicEvent {
                        topic: event.topic.clone(),
                        retained: event.retained,
                        publisher: event.publisher,
                        payload: event.unwrapped_payload(),
                    })
                    .collect(),
            );
            if drained.error.is_some() {
                // The broker went away (its restart replays the retained
                // values on the next subscription), or wrote a ring it
                // should not have: subscribe again later. The old record
                // goes whatever the broker says.
                self.subscriber.forget(id);
                entry.sub = None;
                entry.more = false;
                entry.retry_at = now.saturating_add(RETRY_TICKS);
                entry.queue.set_subscribed(false);
            }
        }
    }

    /// The tick a missing subscription may be tried again; `None` when none
    /// is waiting for one.
    pub(super) fn retry_at(&self) -> Option<u64> {
        self.entries
            .iter()
            .filter(|entry| entry.sub.is_none() && !entry.refused)
            .map(|entry| entry.retry_at)
            .min()
    }

    /// Whether a drain left events behind.
    #[cfg(test)]
    pub(super) fn busy(&self) -> bool {
        self.entries.iter().any(|entry| entry.more)
    }
}
