//! Subscription doorbells: a bell rings once when events are queued and
//! nobody is pulling them, and is re-armed when its owner drains the queue
//! (an empty `NextEvent`) or when a reply that would have carried the head
//! event never reached the owner ([`Broker::unring`]).

use alloc::vec::Vec;

use crate::broker::{Broker, Refusal};
use crate::tenant::{Client, Tenant};

/// Whether two clients may be charged against one kernel queue quota (it is
/// per uid): the same task slot, the same tenant, or apps of the same uid.
fn shares_quota(a: Client, b: Client) -> bool {
    match (a.tenant, b.tenant) {
        _ if a.slot == b.slot || a.tenant == b.tenant => true,
        (Tenant::App { uid: x, .. }, Tenant::App { uid: y, .. }) => x == y,
        _ => false,
    }
}

impl<B: Copy> Broker<B> {
    /// Install `bell` as subscription `id`'s doorbell (owner only) and return
    /// the one it replaces, for the caller to close. The bell is unrung, so
    /// queued events ring it.
    pub fn set_bell(&mut self, id: u64, client: Client, bell: B) -> Result<Option<B>, Refusal> {
        let index = self.index_of(id, client)?;
        let sub = &mut self.subscriptions[index];
        sub.rung = false;
        Ok(sub.bell.replace(bell))
    }

    /// The bells to ring now: every unrung bell whose subscription has an
    /// event queued (parked pulls were answered first, so nobody is pulling
    /// it). Each is marked rung until its owner drains the queue.
    pub fn bells_due(&mut self) -> Vec<(u64, B)> {
        let mut due = Vec::new();
        for sub in self.subscriptions.iter_mut() {
            if let Some(bell) = sub.bell.filter(|_| !sub.rung && sub.queued() > 0) {
                sub.rung = true;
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
        }
    }

    /// Re-arm subscription `id`'s bell later, not now: a reply carrying its
    /// head event was refused for a reason that may repeat (the owner over
    /// its queue quota, which another task of its uid can hold briefly), so
    /// ringing at once could loop ring, poll and refusal as fast as both
    /// tasks run. The bell is re-armed by the next matching publish or after
    /// the next turn served for a client of another uid with no refused
    /// reply ([`Broker::rearm_deferred`]),
    /// whichever comes first: paced by unrelated traffic, and a rarely
    /// published topic is not stranded. A drained queue re-arms it as usual.
    pub fn unring_later(&mut self, id: u64) {
        if let Some(sub) = self.subscriptions.iter_mut().find(|sub| sub.id == id) {
            sub.rearm = true;
        }
    }

    /// A broker turn served for `sender` ended: re-arm every bell
    /// [`Broker::unring_later`] deferred whose owner shares no quota with
    /// the sender, unless the turn itself had a reply `refused`. Neither a
    /// turn that hit the refusal nor any turn of the owner's own uid (an
    /// empty poll or a parked pull of another of its tasks goes through
    /// even while the uid is over quota) may re-arm it: subscribers of one
    /// uid over its queue quota (the quota is the uid's, the bell notes are
    /// the broker's) would otherwise re-ring each other forever.
    pub fn rearm_deferred(&mut self, sender: Client, refused: bool) {
        if refused {
            return;
        }
        for sub in self.subscriptions.iter_mut() {
            if sub.rearm && !shares_quota(sub.client(), sender) {
                sub.rearm = false;
                sub.rung = false;
            }
        }
    }

    /// Forget subscription `id`'s bell (its owner's end closed); the handle
    /// for the caller to close.
    pub fn drop_bell(&mut self, id: u64) -> Option<B> {
        self.subscriptions
            .iter_mut()
            .find(|sub| sub.id == id)
            .and_then(|sub| sub.bell.take())
    }
}
