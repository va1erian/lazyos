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

use lazyos_sys::msg::{self, Source};

pub use lazyos_sys::msg::{Doorbell, Ready, ERROR, HANGUP, READABLE, WRITABLE};

use super::types::{Error, Result};
use super::{errno, Endpoint};

/// A wait set and the kernel doorbell ends it opened.
pub struct WaitSet {
    handle: u64,
    /// Wait ends [`WaitSet::add_doorbell`] opened (token, end), closed with
    /// the set.
    doorbells: Vec<(u64, u64)>,
}

/// The [`WaitSet::wait_mask`] bit of `source` in a set made by
/// [`WaitSet::of`]: the top bits, one per doorbell, clear of the endpoints'.
pub const fn bell(source: Doorbell) -> u64 {
    1 << bell_token(source)
}

const fn bell_token(source: Doorbell) -> u64 {
    64 - source as u64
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

    /// A set for a loop that reads a mask: endpoint `i` under token `i`
    /// (bit `i` of [`WaitSet::wait_mask`]), each doorbell under its
    /// [`bell`] bit.
    pub fn of(endpoints: &[Endpoint], doorbells: &[Doorbell]) -> Result<WaitSet> {
        let mut set = WaitSet::new()?;
        for (token, endpoint) in (0u64..).zip(endpoints) {
            set.add_endpoint(*endpoint, token)?;
        }
        for &source in doorbells {
            set.add_doorbell(source, bell_token(source))?;
        }
        Ok(set)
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
    /// it opens and returns it, for the take after a wake ([`wait_mask`]
    /// takes it itself).
    ///
    /// [`wait_mask`]: WaitSet::wait_mask
    pub fn add_doorbell(&mut self, source: Doorbell, token: u64) -> Result<u64> {
        let end = msg::doorbell(source).map_err(Error::Errno)?;
        if let Err(error) = self.add(Source::Notify(end), token, READABLE) {
            let _ = msg::close_handle(end);
            return Err(error);
        }
        self.doorbells.push((token, end));
        Ok(end)
    }

    /// Stop watching the doorbell under `token` and close the wait end
    /// [`WaitSet::add_doorbell`] opened for it.
    pub fn remove_doorbell(&mut self, token: u64) {
        let _ = self.remove(token);
        if let Some(at) = self.doorbells.iter().position(|(t, _)| *t == token) {
            let (_, end) = self.doorbells.swap_remove(at);
            let _ = msg::close_handle(end);
        }
    }

    /// Take the word of the doorbell under `token`, after a wait reported
    /// it, so it stays quiet until it rings again.
    pub fn take_doorbell(&self, token: u64) {
        if let Some(&(_, end)) = self.doorbells.iter().find(|(t, _)| *t == token) {
            let _ = msg::notify_take(end);
        }
    }

    /// Whether the set holds a doorbell under `token`.
    pub fn has_doorbell(&self, token: u64) -> bool {
        self.doorbells.iter().any(|(t, _)| *t == token)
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
    /// at the deadline. A doorbell the set opened has its word taken, so
    /// it stays quiet until it rings again; the loop does the work it
    /// announces (reaps, drains) before the next wait.
    pub fn wait_mask(&self, deadline: Option<u64>) -> Result<u64> {
        let mut ready = [Ready::default(); 64];
        let count = self.wait(&mut ready, deadline)?;
        let mut mask = 0;
        for item in &ready[..count] {
            if let Some(&(_, end)) = self.doorbells.iter().find(|(t, _)| *t == item.token) {
                let _ = msg::notify_take(end);
            }
            if item.token < 64 {
                mask |= 1 << item.token;
            }
        }
        Ok(mask)
    }

    /// The set's handle.
    pub const fn handle(&self) -> u64 {
        self.handle
    }
}

impl Drop for WaitSet {
    fn drop(&mut self) {
        for (_, end) in self.doorbells.drain(..) {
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
    /// What the owner last asked for: a change forgets the hang-up history,
    /// which belongs to the endpoint the owner held before, not to a new
    /// one that happens to get its number.
    wanted: Option<u64>,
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
        if self.wanted != want {
            self.wanted = want;
            self.suspect = None;
            self.hung = None;
        }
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

/// A persistent set for a loop that waits on a list of endpoints which
/// changes now and then (a controller's interrupt channel, a radio's event
/// endpoint): each [`EndpointSet::wait`] brings the set up to date with the
/// list it is given (endpoint `i` under token `i`, changing only what
/// changed) and parks. An endpoint that hung up is reported and dropped, so
/// the next wait adds its number afresh: a closed number that names a new
/// endpoint is watched, a dead one reports again, as `recv` would.
#[derive(Default)]
pub struct EndpointSet {
    set: Option<WaitSet>,
    /// The endpoint handle each token holds.
    held: Vec<Option<u64>>,
}

impl EndpointSet {
    /// An empty set; the kernel's is made at the first wait.
    pub const fn new() -> EndpointSet {
        EndpointSet {
            set: None,
            held: Vec::new(),
        }
    }

    /// Park until one of `endpoints` has a message or hangs up, or
    /// `deadline` (absolute ticks, `None` for ever) passes: bit `i` for
    /// `endpoints[i]`, `0` at the deadline.
    pub fn wait(&mut self, endpoints: &[Endpoint], deadline: Option<u64>) -> Result<u64> {
        if self.set.is_none() {
            self.set = Some(WaitSet::new()?);
        }
        let Some(set) = self.set.as_mut() else {
            return Ok(0);
        };
        sync_endpoints(set, &mut self.held, endpoints)?;
        let mut ready = [Ready::default(); 16];
        let count = set.wait(&mut ready, deadline)?;
        let mut mask = 0;
        for item in &ready[..count] {
            if item.events & HANGUP != 0 {
                let _ = set.remove(item.token);
                if let Some(slot) = self.held.get_mut(item.token as usize) {
                    *slot = None;
                }
            }
            if item.token < 64 {
                mask |= 1 << item.token;
            }
        }
        Ok(mask)
    }
}

/// Make token `i` of `set` hold `endpoints[i]`, and no token past them.
fn sync_endpoints(
    set: &mut WaitSet,
    held: &mut Vec<Option<u64>>,
    endpoints: &[Endpoint],
) -> Result<()> {
    let tokens = held.len().max(endpoints.len());
    held.resize(tokens, None);
    for (token, slot) in held.iter_mut().enumerate() {
        let want = endpoints.get(token).map(|endpoint| endpoint.handle());
        if *slot == want {
            continue;
        }
        if slot.take().is_some() {
            let _ = set.remove(token as u64);
        }
        if let Some(endpoint) = endpoints.get(token) {
            set.add_endpoint(*endpoint, token as u64)?;
            *slot = want;
        }
    }
    held.truncate(endpoints.len());
    Ok(())
}

/// An absolute tick as an absolute `monotonic_ns`: both clocks count from
/// boot, so the distance from now carries over.
pub fn ticks_to_ns(deadline: u64) -> u64 {
    let now = lazyos_sys::time::clock();
    let ahead = deadline.saturating_sub(now);
    lazyos_sys::time::monotonic_ns().saturating_add(ahead.saturating_mul(lazyos_sys::time::TICK_NS))
}
