//! Where a subscription's events go: the subscriber's event ring and its
//! notification (`docs/architecture/event-rings-and-wait-sets.md`, piece 3).
//!
//! The broker decides what to write and when to wake; the [`Sink`] does the
//! writing and the waking. `messengerd`'s sink is an `eventring::Producer`
//! over the mapped buffer plus the notification's signal end, and closes both
//! when dropped; the host tests use a model.

use messenger_generated::os_lazy_messenger_topics_v1::Event;

/// What [`Sink::push`] did with one event.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Push {
    /// Written; it leaves the broker's queue.
    Placed,
    /// No room now: the ring is stalled until the subscriber drains it.
    Full,
    /// Larger than the ring could ever hold: dropped (counted as a drop).
    TooLong,
    /// The ring is corrupt (the subscriber scribbled on its positions): the
    /// subscription is removed.
    Dead,
}

/// One subscription's ring and notification, as the broker uses them.
pub trait Sink {
    /// Write one event, whole or not at all.
    fn push(&mut self, event: &Event) -> Push;
    /// Whether the subscriber has read everything written; `None` when the
    /// ring is corrupt.
    fn is_empty(&mut self) -> Option<bool>;
    /// Whether the subscriber asked for a wake since the last call,
    /// clearing the request.
    fn take_armed(&mut self) -> bool;
    /// Mark the ring stalled; `true` when this set the flag.
    fn stall(&mut self) -> bool;
    /// Wake the subscriber; `false` when nobody holds the notification's
    /// wait end any more (the subscriber is gone).
    fn signal(&mut self) -> bool;
    /// Whether the subscriber still holds the wait end, waking nobody.
    fn alive(&mut self) -> bool;
}
