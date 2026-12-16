//! Sending a topics reply and telling why one failed.
//!
//! A vanished caller (`-ENOENT`: its deadline passed, it canceled or exited)
//! is an ordinary race; the turn rolls back a subscription whose id it never
//! learned. Any other refusal is traced, within a budget, since a client can
//! repeat it at its own pace.

use user::messenger::{self, errno};
use user::trace;

/// What became of one reply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Reply {
    /// The caller received it.
    Delivered,
    /// The caller's transaction is gone (timed out, canceled, exited).
    Gone,
    /// The kernel refused it for another reason, which may persist.
    Refused,
}

/// Refused replies are a symptom a subscriber can repeat at its own pace:
/// at most this many lines per window (10 ms ticks).
static REFUSED: tracefmt::Budget = tracefmt::Budget::new(8, 100);

/// Send `parcel` as the reply to `txn`. A refusal other than a vanished
/// caller is traced under `what`, within [`REFUSED`].
pub(super) fn send(
    endpoint: &messenger::Endpoint,
    txn: u64,
    parcel: &libmessenger::Parcel,
    what: &str,
) -> Reply {
    match endpoint.reply(txn, parcel) {
        Ok(()) => Reply::Delivered,
        Err(error) if error.errno() == Some(-errno::ENOENT) => Reply::Gone,
        Err(error) => {
            if trace::within(&REFUSED, trace::Channel::Msgrd) {
                trace::line!(
                    trace::Channel::Msgrd,
                    "REPLY:REFUSED errno={} what={what}",
                    error.errno().unwrap_or(0)
                );
            }
            Reply::Refused
        }
    }
}
