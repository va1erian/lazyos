//! The time fallback for deferred bell re-arms.
//!
//! A reply refused for a reason that may repeat (the owner's uid over its
//! queue quota) defers its bell's re-arm to the next matching publish or the
//! next clean turn of another uid (`Broker::rearm_deferred`). On a desktop
//! where every app runs as one uid and the platform side is idle, neither may
//! come for a long time, and the queued event would sit behind a silent bell.
//! So a deferred re-arm also fires after at most [`REARM_BACKOFF_TICKS`],
//! whatever the traffic: slow enough that a refusal that persists costs one
//! ring and one poll per backoff, not a loop as fast as both tasks run.

use user::sys;

use super::handlers::{ring_bells, Broker};

/// The longest a deferred re-arm waits (PIT ticks).
pub(super) const REARM_BACKOFF_TICKS: u64 = 5;

/// When the oldest pending deferred re-arm is due.
#[derive(Default)]
pub(super) struct Rearm {
    due: Option<u64>,
}

impl Rearm {
    /// After every turn and on a timed-out receive: start the backoff for a
    /// newly deferred re-arm, or re-arm and ring every deferred bell once it
    /// is due.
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
