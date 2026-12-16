//! A wait set (`docs/architecture/event-rings-and-wait-sets.md`, piece 2):
//! one persistent, level-triggered set per event loop holding every source
//! that can give it work (endpoints, notifications such as a topic
//! subscription's, the kernel's doorbells, Linux descriptors), each under a
//! token of the loop's choosing. [`WaitSet::wait`] parks until one is ready
//! and reports which; the set is never rebuilt per wait and has no item cap
//! beyond the kernel's quota.
//!
//! Readiness is a level: a source stays ready until the loop consumes what
//! made it ready (receives the message, takes the notification's word), so a
//! loop that handles a token and forgets to consume it is woken again at
//! once, never stranded.

use alloc::vec::Vec;

use lazyos_sys::msg::{self, Doorbell, Source};

pub use lazyos_sys::msg::{Ready, ERROR, HANGUP, READABLE, WRITABLE};

use super::types::{Error, Result};
use super::{errno, Endpoint};

/// A wait set and the kernel doorbell ends it opened.
pub struct WaitSet {
    handle: u64,
    /// Wait ends [`WaitSet::add_doorbell`] opened, closed with the set.
    doorbells: Vec<u64>,
}

impl WaitSet {
    /// A new, empty set.
    pub fn new() -> Result<WaitSet> {
        let handle = msg::waitset_create().map_err(Error::Errno)?;
        Ok(WaitSet {
            handle,
            doorbells: Vec::new(),
        })
    }

    /// Watch `endpoint`: ready when it has a message or its peer closed.
    pub fn add_endpoint(&mut self, endpoint: Endpoint, token: u64) -> Result<()> {
        self.add(Source::Endpoint(endpoint.handle()), token, READABLE)
    }

    /// Watch a notification's wait end (a topic subscription's,
    /// `central::Subscription::notify`): ready while its word is set.
    pub fn add_notify(&mut self, wait_end: u64, token: u64) -> Result<()> {
        self.add(Source::Notify(wait_end), token, READABLE)
    }

    /// Watch one of this task's kernel doorbells. The set owns the wait end
    /// it opens; [`WaitSet::doorbell_end`] gives it back for a take.
    pub fn add_doorbell(&mut self, source: Doorbell, token: u64) -> Result<u64> {
        let end = msg::doorbell(source).map_err(Error::Errno)?;
        if let Err(error) = self.add(Source::Notify(end), token, READABLE) {
            let _ = msg::close_handle(end);
            return Err(error);
        }
        self.doorbells.push(end);
        Ok(end)
    }

    /// Watch Linux descriptor `fd` for `interest` ([`READABLE`],
    /// [`WRITABLE`]).
    pub fn add_fd(&mut self, fd: u32, token: u64, interest: u32) -> Result<()> {
        self.add(Source::Fd(fd), token, interest)
    }

    fn add(&mut self, source: Source, token: u64, interest: u32) -> Result<()> {
        msg::waitset_add(self.handle, source, token, interest).map_err(Error::Errno)
    }

    /// Stop watching `token`.
    pub fn remove(&mut self, token: u64) -> Result<()> {
        msg::waitset_remove(self.handle, token).map_err(Error::Errno)
    }

    /// Park until an item is ready or `deadline` (absolute ticks; `None`
    /// waits for ever) passes, filling `out` from the front: how many, `0`
    /// at the deadline. A past deadline only looks.
    pub fn wait(&self, out: &mut [Ready], deadline: Option<u64>) -> Result<usize> {
        self.wait_ns(out, deadline.map(ticks_to_ns))
    }

    /// [`WaitSet::wait`] with an absolute `monotonic_ns` deadline, for a
    /// frame or a timer finer than the 100 Hz tick.
    pub fn wait_ns(&self, out: &mut [Ready], deadline_ns: Option<u64>) -> Result<usize> {
        match msg::waitset_wait(self.handle, out, deadline_ns) {
            Ok(count) => Ok(count),
            Err(code) if code == -errno::ETIMEDOUT => Ok(0),
            Err(code) => Err(Error::Errno(code)),
        }
    }

    /// [`WaitSet::wait`] as a mask of the ready tokens (bit `token` for
    /// each token below 64): for a loop that numbers its few sources. `0`
    /// at the deadline.
    pub fn wait_mask(&self, deadline: Option<u64>) -> Result<u64> {
        let mut ready = [Ready::default(); 64];
        let count = self.wait(&mut ready, deadline)?;
        Ok(ready[..count]
            .iter()
            .filter(|item| item.token < 64)
            .fold(0, |mask, item| mask | 1 << item.token))
    }

    /// The set's handle.
    pub const fn handle(&self) -> u64 {
        self.handle
    }
}

impl Drop for WaitSet {
    fn drop(&mut self) {
        for end in self.doorbells.drain(..) {
            let _ = msg::close_handle(end);
        }
        let _ = msg::close_handle(self.handle);
    }
}

/// An endpoint a loop holds in its set under one token while the endpoint
/// itself may change (a peer that reconnects hands out a new one) or hang
/// up.
///
/// A hang-up is believed only the second time in a row. Handle numbers are
/// reused, so the endpoint the loop's link closed and the one it opened next
/// can share a number: the set, still holding the closed object, reports a
/// hang-up for a live endpoint. The first report therefore takes the item
/// out and adds it afresh (the number's object now); only a fresh item that
/// hangs up again is left out, until another endpoint replaces it (it would
/// report the hang-up at every wait).
#[derive(Default)]
pub struct EndpointSlot {
    held: Option<u64>,
    /// Reported hung up once, and added afresh since.
    suspect: Option<u64>,
    hung: Option<u64>,
}

impl EndpointSlot {
    /// Keep `set` holding `endpoint` (or nothing) under `token`; call it
    /// every pass before the wait. Cheap when nothing changed.
    pub fn sync(&mut self, set: &mut WaitSet, token: u64, endpoint: Option<Endpoint>) {
        let want = endpoint.map(Endpoint::handle);
        if self.held == want {
            return;
        }
        if self.held.take().is_some() {
            let _ = set.remove(token);
        }
        let Some(endpoint) = endpoint else {
            return;
        };
        if self.hung != want && set.add_endpoint(endpoint, token).is_ok() {
            self.held = want;
            self.hung = None;
        }
    }

    /// The wait reported `token` with [`HANGUP`]: take it out of the set,
    /// to be added afresh by the next [`sync`](Self::sync), or left out if
    /// the fresh item hung up too.
    pub fn hang_up(&mut self, set: &mut WaitSet, token: u64) {
        let _ = set.remove(token);
        let held = self.held.take();
        if held.is_some() && self.suspect == held {
            self.hung = held;
            self.suspect = None;
        } else {
            self.suspect = held;
        }
    }

    /// The wait reported `token` ready without a hang-up: it is live.
    pub fn live(&mut self) {
        self.suspect = None;
    }
}

/// An absolute tick as an absolute `monotonic_ns`: both clocks count from
/// boot, so the distance from now carries over.
pub fn ticks_to_ns(deadline: u64) -> u64 {
    let now = lazyos_sys::time::clock();
    let ahead = deadline.saturating_sub(now);
    lazyos_sys::time::monotonic_ns().saturating_add(ahead.saturating_mul(lazyos_sys::time::TICK_NS))
}
