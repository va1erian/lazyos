//! A followed topic: the typed stream, its notification and its reconnect,
//! in one place for every native service that reads a topic.
//!
//! A [`Feed`] is made with the generated `subscribe_<topic>` helper of the
//! topic it follows. It never waits on the broker and never reads on a timer:
//!
//! * [`Feed::ensure`] makes the stream when it is missing, with one registry
//!   lookup (the broker may not be up yet) and every call bounded, at most
//!   once per [`RETRY_TICKS`]; a service that has nothing else to wake it
//!   asks [`Feed::next_retry`] for the one timed wake that ends with the
//!   first success;
//! * the stream's events arrive in its event ring
//!   (`docs/architecture/event-rings-and-wait-sets.md`): reading them is no
//!   call, so [`Feed::drain`] can read at any moment, and [`Feed::watch`]
//!   keeps the loop's wait set watching it;
//! * the broker writes an event into every ring before it answers the
//!   publisher, so a request the publisher sends next finds the event
//!   already in the ring: reading at that request needs no wait.
//!
//! A broken stream (the broker went away, its ring is corrupt) is dropped and
//! made again, retained replay included.

use alloc::vec::Vec;

use messenger_generated::topics::{Event, NextError, Subscription};

use super::Bus;
use crate::messenger::waitset::WaitSet;
use crate::messenger::Result;
use crate::sys;

/// Ticks (100 Hz) between attempts to make a missing stream.
pub const RETRY_TICKS: u64 = 50;
/// Ticks one call to the broker may take.
const BOUND_TICKS: u64 = 50;

/// The typed stream a [`Feed`] holds.
pub type Stream<T> = Subscription<super::Subscription, T>;

/// One followed topic.
pub struct Feed<T> {
    /// The generated `subscribe_*` helper, with the topic's arguments filled.
    open: fn(&mut Bus) -> Result<Stream<T>>,
    stream: Option<Stream<T>>,
    /// The broker, once found; dropped (and so released) when a subscribe
    /// fails, so the next attempt looks it up again.
    bus: Option<Bus>,
    next_try: u64,
}

impl<T> Feed<T> {
    /// A feed that follows what `open` subscribes to.
    pub const fn new(open: fn(&mut Bus) -> Result<Stream<T>>) -> Feed<T> {
        Feed {
            open,
            stream: None,
            bus: None,
            next_try: 0,
        }
    }

    /// Whether the stream is not there (yet).
    pub fn missing(&self) -> bool {
        self.stream.is_none()
    }

    /// The tick to wake at to try making the missing stream again, or to
    /// send a refused kick again; `None` while the stream's notification
    /// will wake the reader.
    pub fn next_retry(&self) -> Option<u64> {
        match &self.stream {
            Some(stream) => stream.handle().retry_at(),
            // Never tick 0: a wait reads a deadline of 0 as none at all,
            // which would cancel every other timed wake its caller merges.
            None => Some(self.next_try.max(1)),
        }
    }

    /// Make the stream if it is missing and its time has come. Returns whether
    /// it was made now (a loop then adds [`Feed::notify`] to its wait set).
    pub fn ensure(&mut self) -> bool {
        let now = sys::clock();
        // Without a broker the attempt is one registry lookup, so it is made
        // on every call (a service that just came up is found at once); the
        // pause is for a subscribe the broker refused or timed out.
        if self.stream.is_some() || (self.bus.is_some() && now < self.next_try) {
            return false;
        }
        self.next_try = now + RETRY_TICKS;
        if self.bus.is_none() {
            // One lookup, never a wait: the broker may not be up yet.
            let Ok(bus) = Bus::connect() else {
                return false;
            };
            self.bus = Some(bus.bounded(BOUND_TICKS));
        }
        let Some(bus) = self.bus.as_mut() else {
            return false;
        };
        match (self.open)(bus) {
            Ok(stream) => {
                self.stream = Some(stream);
                true
            }
            Err(_) => {
                // A stale endpoint (the broker restarted) is looked up again.
                self.bus = None;
                false
            }
        }
    }

    /// [`Feed::ensure`] without the pause after a failed attempt: for a
    /// request that needs the stream now. Returns whether the stream exists.
    pub fn ensure_now(&mut self) -> bool {
        self.next_try = 0;
        self.ensure();
        !self.missing()
    }

    /// Keep `set` watching this feed under `token`: a stream made since the
    /// last call is added (a dropped one left the set as it dropped). Call
    /// it every pass, before the wait. Returns whether the feed is watched.
    pub fn watch(&mut self, set: &mut WaitSet, token: u64) -> bool {
        let Some(stream) = &mut self.stream else {
            return false;
        };
        let subscription = stream.handle_mut();
        subscription.watched() || subscription.watch(set, token).is_ok()
    }

    /// Read every event the ring holds, handing each decoded one to `apply`
    /// (a payload that does not decode is skipped). `woke`: the loop's wait
    /// reported [`Feed::notify`], whose word is taken first so the wait set
    /// does not report it again for what is read here.
    pub fn drain(&mut self, woke: bool, mut apply: impl FnMut(Event<T>)) {
        let Some(stream) = &mut self.stream else {
            return;
        };
        if woke {
            stream.handle_mut().ready();
        }
        loop {
            match stream.next() {
                Ok(Some(event)) => apply(event),
                Ok(None) => return,
                Err(NextError::Decode(_)) => {}
                Err(NextError::Transport(_)) => {
                    self.stream = None;
                    return;
                }
            }
        }
    }

    /// Read until `done` says what the caller needs has arrived, waiting up
    /// to `ticks` for more events. For a request that cannot be answered
    /// before a record published *after* it was sent. Returns `done`'s last
    /// answer.
    pub fn read_until(
        &mut self,
        ticks: u64,
        mut apply: impl FnMut(Event<T>),
        done: impl Fn() -> bool,
    ) -> bool {
        let until = sys::clock() + ticks;
        loop {
            self.drain(false, &mut apply);
            if done() {
                return true;
            }
            let Some(stream) = &mut self.stream else {
                return false;
            };
            if sys::clock() >= until || !matches!(stream.handle_mut().park(Some(until)), Ok(true)) {
                return done();
            }
        }
    }

    /// Every event of a drain, collected (for a caller that must act on the
    /// batch while holding something the callback could not borrow).
    pub fn drain_all(&mut self, woke: bool) -> Vec<Event<T>> {
        let mut events = Vec::new();
        self.drain(woke, |event| events.push(event));
        events
    }
}
