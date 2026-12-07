//! Subscription doorbells: a bell rings once when events are queued and
//! nobody is pulling them, and is re-armed when its owner drains the queue
//! (an empty `NextEvent`) or when a reply that would have carried the head
//! event never reached the owner ([`Broker::unring`], or
//! [`Broker::unring_later`] and [`Broker::rearm_all_deferred`]).

use alloc::vec::Vec;

use crate::broker::{Broker, Refusal};
use crate::tenant::Client;

impl<B: Copy> Broker<B> {
    /// Install `bell` as subscription `id`'s doorbell (owner only) and return
    /// the one it replaces, for the caller to close. The bell is unrung, so
    /// queued events ring it.
    pub fn set_bell(&mut self, id: u64, client: Client, bell: B) -> Result<Option<B>, Refusal> {
        let index = self.index_of(id, client)?;
        let sub = &mut self.subscriptions[index];
        sub.rung = false;
        sub.rearm = false;
        Ok(sub.bell.replace(bell))
    }

    /// The bells to ring now: every unrung bell whose subscription has an
    /// event queued (parked pulls were answered first, so nobody is pulling
    /// it). Each is marked rung until its owner drains the queue.
    pub fn bells_due(&mut self) -> Vec<(u64, B)> {
        let mut due = Vec::new();
        for sub in self.subscriptions.iter_mut() {
            if let Some(bell) = sub.bell.filter(|_| !sub.rung && sub.queued() > 0) {
                // Ringing settles a deferred re-arm too: the bell rings once
                // until the owner drains the queue.
                sub.rung = true;
                sub.rearm = false;
                due.push((sub.id, bell));
            }
        }
        due
    }

    /// Re-arm subscription `id`'s bell because a reply carrying its head
    /// event failed delivery. The usual case is a poll that timed out in the
    /// kernel before the broker served it: the owner took the timeout for an
    /// empty queue and went back to waiting on its bell, but the broker never
    /// saw an empty pull, so without this the bell would stay rung over a
    /// non-empty queue and never ring again. The next [`Broker::bells_due`]
    /// rings it.
    pub fn unring(&mut self, id: u64) {
        if let Some(sub) = self.subscriptions.iter_mut().find(|sub| sub.id == id) {
            sub.rung = false;
            sub.rearm = false;
        }
    }

    /// Re-arm subscription `id`'s bell later, not now: a reply carrying its
    /// head event (or the wake of a parked pull) was refused for a reason
    /// that may repeat (the owner over its queue quota, which another task
    /// of its uid can hold briefly), so ringing at once could loop ring,
    /// poll and refusal as fast as both tasks run. The bell counts as rung
    /// until the broker's owner re-arms it after a backoff
    /// ([`Broker::rearm_all_deferred`]): time alone paces it, whatever the
    /// traffic, so a refusal that persists costs about one ring and one poll
    /// per backoff and a rarely published topic is not stranded. A drained
    /// queue re-arms it as usual. A subscription without a bell has nothing
    /// to re-arm.
    pub fn unring_later(&mut self, id: u64) {
        if let Some(sub) = self.subscriptions.iter_mut().find(|sub| sub.id == id) {
            sub.rung = true;
            sub.rearm = sub.bell.is_some();
            self.deferred |= sub.rearm;
        }
    }

    /// Whether a bell's re-arm was deferred ([`Broker::unring_later`]) since
    /// the last [`Broker::rearm_all_deferred`]. Cheap, and may be stale
    /// (the deferral since settled by a drain or a ring): the worst a stale
    /// answer costs is one [`Broker::rearm_all_deferred`] with nothing to do.
    pub fn has_deferred(&self) -> bool {
        self.deferred
    }

    /// Re-arm every deferred bell: what the broker's owner runs once the
    /// backoff after a deferral has passed.
    pub fn rearm_all_deferred(&mut self) {
        self.deferred = false;
        for sub in self.subscriptions.iter_mut() {
            if core::mem::take(&mut sub.rearm) {
                sub.rung = false;
            }
        }
    }

    /// Forget subscription `id`'s bell (its owner's end closed); the handle
    /// for the caller to close.
    pub fn drop_bell(&mut self, id: u64) -> Option<B> {
        let sub = self.subscriptions.iter_mut().find(|sub| sub.id == id)?;
        sub.rearm = false;
        sub.bell.take()
    }
}
