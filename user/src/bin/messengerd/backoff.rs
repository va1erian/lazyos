//! The backoff that re-arms deferred bells.
//!
//! A reply refused for a reason that may repeat (the owner's uid over its
//! queue quota) defers its bell's re-arm (`Broker::unring_later`). Traffic
//! must not re-arm it: a busy publisher or poller, or this daemon's own
//! self-soak, would then drive ring, poll and refusal at its own rate. Time
//! does: every deferred bell is re-armed [`REARM_BACKOFF_TICKS`] after the
//! first deferral, so a refusal that persists costs one ring and one poll
//! per backoff, and a rarely published topic is not stranded. This is a
//! one-shot deadline while a deferral is pending, not a periodic poll: an
//! idle broker sleeps with no deadline.

use user::sys;

use super::handlers::{ring_bells, Broker};

/// How long a deferred re-arm waits (PIT ticks).
pub(super) const REARM_BACKOFF_TICKS: u64 = 5;

/// When the pending deferred re-arms are due.
#[derive(Default)]
pub(super) struct Rearm {
    due: Option<u64>,
}

impl Rearm {
    /// After every message and on a timed-out receive: start the backoff for
    /// a newly deferred re-arm, or re-arm and ring every deferred bell once
    /// it is due.
    pub(super) fn settle(&mut self, broker: &mut Broker) {
        if !broker.has_deferred() {
            self.due = None;
            return;
        }
        let now = sys::clock();
        match self.due {
            Some(due) if now >= due => {
                broker.rearm_all_deferred();
                ring_bells(broker);
                self.due = None;
            }
            Some(_) => {}
            None => self.due = Some(now + REARM_BACKOFF_TICKS),
        }
    }

    /// The receive deadline that wakes the broker for the backoff.
    pub(super) fn deadline(&self) -> Option<u64> {
        self.due
    }
}
