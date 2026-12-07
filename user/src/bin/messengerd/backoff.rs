//! The backoff that re-arms deferred bells.
//!
//! A reply refused for a reason that may repeat (the owner's uid over its
//! queue quota) defers its bell's re-arm (`Broker::unring_later`). Traffic
//! must not re-arm it: a busy publisher or poller, or this daemon's own
//! self-soak, would then drive ring, poll and refusal at its own rate. Time
//! does: deferred bells are re-armed once [`REARM_BACKOFF_TICKS`] have passed
//! since the first deferral, so a refusal that persists costs one ring and
//! one poll per backoff, and a rarely published topic is not stranded. This
//! is a one-shot deadline while a deferral is pending, not a periodic poll:
//! an idle broker sleeps with no deadline.

use user::sys;

use super::handlers::{ring_bells, Broker};

/// How long a deferred re-arm waits at least (PIT ticks).
pub(super) const REARM_BACKOFF_TICKS: u64 = 5;

/// When the pending deferred re-arms are due.
#[derive(Default)]
pub(super) struct Rearm {
    due: Option<u64>,
}

impl Rearm {
    /// Before serving a message and on a timed-out receive: re-arm and ring
    /// every deferred bell once the backoff since the first pending deferral
    /// passed. Never after a turn, so a re-arm deferred in that turn waits at
    /// least until the next message or timeout (one deferred later than the
    /// first shares its deadline, at worst one extra ring per backoff).
    pub(super) fn fire(&mut self, broker: &mut Broker) {
        if self.due.is_some_and(|due| sys::clock() >= due) {
            self.due = None;
            broker.rearm_all_deferred();
            ring_bells(broker);
        }
    }

    /// After serving a message: start the backoff for a newly deferred
    /// re-arm.
    pub(super) fn arm(&mut self, broker: &Broker) {
        if self.due.is_none() && broker.has_deferred() {
            self.due = Some(sys::clock() + REARM_BACKOFF_TICKS);
        }
    }

    /// The receive deadline that wakes the broker for the backoff.
    pub(super) fn deadline(&self) -> Option<u64> {
        self.due
    }
}
