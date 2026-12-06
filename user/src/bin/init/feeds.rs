//! The events `init` learns from, read off the central broker.
//!
//! * `logind`'s login records (`system/events/login/session/<id>` and
//!   `.../end`): who owns each session, and a logout that ends its tasks
//!   (`sessions.rs`, `logout.rs`, issues #623, #651);
//! * `pkgd`'s provisioning progress (`system/events/pkg/provision`), for the
//!   autostart (`provisioning.rs`).
//!
//! Each is a [`central::Feed`]: the generated typed subscription, so nothing
//! here decodes a payload. Their doorbells are what the supervisor's loop
//! parks on beside its requests ([`Feeds::endpoints`]): an idle `init` does
//! not wake for them, and a record is read before the requests queued behind
//! it (the bell rings inside the publish, before its publisher can send
//! anything else). `messengerd` is a child of this supervisor, so the feeds
//! are made when it serves (the `Ready` that wakes the loop);
//! [`Feeds::next_retry`] is the one timed wake until then, and again for a
//! feed the broker was too busy to answer.
//!
//! The publisher of every record is checked against the running manifest row
//! it must be (the event carries the kernel-stamped task slot), as the
//! per-service broker did with the message sender.

use alloc::vec::Vec;

use user::central::Feed;
use user::messenger::pkgd::PkgEvent;
use user::messenger::{logind, pkgd, Endpoint};
use user::{sys, trace};

use super::service::Service;

/// Ticks (100 Hz) the last pull of [`Feeds::catch_up`] waits for a record.
const CATCH_UP_TICKS: u64 = 3;
/// Ticks (100 Hz) [`Feeds::catch_up`] waits for the record of the session a
/// `Launch` names: the wait ends when it arrives, so this only bounds a
/// broker that lost it. Below `logind`'s shell launch deadline (10 s), so a
/// refusal still reaches it.
const OWNER_WAIT_TICKS: u64 = 300;

/// The three feeds and the bits their doorbells have in the loop's wait mask.
pub(super) struct Feeds {
    session: Feed<logind::wire::LoginSession>,
    end: Feed<logind::wire::LoginEnd>,
    provision: Feed<PkgEvent>,
    bits: [u64; 3],
}

impl Feeds {
    pub(super) const fn new() -> Feeds {
        Feeds {
            session: Feed::new(|bus| logind::wire::subscribe_system_events_login_session(bus, "+")),
            end: Feed::new(logind::wire::subscribe_system_events_login_end),
            provision: Feed::new(|bus| pkgd::wire::subscribe_system_events_pkg(bus, "provision")),
            bits: [0; 3],
        }
    }

    /// The tick the loop must wake at: to make the feeds still missing, or to
    /// read again one the broker was too busy to answer (its bell will not
    /// ring for it; [`Feed::next_retry`]).
    pub(super) fn next_retry(&self) -> Option<u64> {
        [
            self.session.next_retry(),
            self.end.next_retry(),
            self.provision.next_retry(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    /// Make the feeds that are missing, once their time has come.
    pub(super) fn ensure(&mut self) {
        self.session.ensure();
        self.end.ensure();
        self.provision.ensure();
    }

    /// The doorbells to park on beside the loop's own endpoints, which take
    /// the first `first_bit` bits of the wait mask.
    pub(super) fn endpoints(&mut self, first_bit: u32) -> Vec<Endpoint> {
        let bells = [self.session.bell(), self.end.bell(), self.provision.bell()];
        let mut parked = Vec::new();
        let mut bit = first_bit;
        for (slot, bell) in self.bits.iter_mut().zip(bells) {
            *slot = 0;
            if let Some(bell) = bell {
                *slot = 1 << bit;
                bit += 1;
                parked.push(bell);
            }
        }
        parked
    }

    /// Read the login feeds for a `Launch` into `session`, whose owner is not
    /// known yet: the session feed until its record arrives (at most
    /// [`OWNER_WAIT_TICKS`]), then the end feed to its end. `logind` publishes
    /// the session record and then sends the `Launch`, but the broker rings
    /// its bell only after it answered the publisher, so the request can be
    /// here before the record, and on a slow or loaded machine well before
    /// it; a feed not made yet (its last attempt failed) is made now, and
    /// its retained replay holds the record. Returns the sessions that ended.
    ///
    /// Only `logind`'s own request (`from_logind`) earns the long wait: it
    /// just published the record. Any other caller gets the old short pull,
    /// so a launch into an ended or unknown session cannot stall the
    /// supervisor.
    pub(super) fn catch_up(
        &mut self,
        services: &[Service],
        session: u64,
        from_logind: bool,
    ) -> Vec<u64> {
        let mut ended = Vec::new();
        if !from_logind {
            self.session.drain_waiting(CATCH_UP_TICKS, |event| {
                super::sessions::observe_session(
                    services,
                    event.publisher,
                    &event.topic,
                    &event.value,
                );
            });
            self.drain_end(services, &mut ended);
            return ended;
        }
        let start = sys::clock();
        let made = self.session.ensure_now();
        let known = self.session.read_until(
            OWNER_WAIT_TICKS,
            |event| {
                super::sessions::observe_session(
                    services,
                    event.publisher,
                    &event.topic,
                    &event.value,
                );
            },
            || super::sessions::owner(session).is_some(),
        );
        let waited = sys::clock().saturating_sub(start);
        if !known {
            trace::line!(
                trace::Channel::Init,
                "LAUNCH:OWNER:UNKNOWN session={session} feed={made} ticks={waited}"
            );
        } else if waited > CATCH_UP_TICKS {
            trace::line!(
                trace::Channel::Init,
                "LAUNCH:OWNER:LATE session={session} ticks={waited}"
            );
        }
        self.drain_end(services, &mut ended);
        ended
    }

    /// The end feed read to its end, the last pull waiting a few ticks.
    fn drain_end(&mut self, services: &[Service], ended: &mut Vec<u64>) {
        self.end.drain_waiting(CATCH_UP_TICKS, |event| {
            if let Some(session) =
                super::sessions::observe_end(services, event.publisher, &event.value)
            {
                ended.push(session);
            }
        });
    }

    /// [`Feeds::catch_up`] for the end feed alone, the last pull waiting one
    /// tick: for the login screen's `Launch`, which follows a logout's
    /// `login/end`.
    pub(super) fn catch_up_end(&mut self, services: &[Service]) -> Vec<u64> {
        let mut ended = Vec::new();
        self.end.drain_waiting(1, |event| {
            if let Some(session) =
                super::sessions::observe_end(services, event.publisher, &event.value)
            {
                ended.push(session);
            }
        });
        ended
    }

    /// Read what rang (`ready` is the wait's mask; `0` reads only the feeds
    /// just made; `now` reads the login feeds whatever rang, for a pass that
    /// is about to serve a request, see [`Feed::drain_now`]) and let each record's reader act on it. Returns the
    /// sessions that ended (a logout), whose tasks the caller must end.
    pub(super) fn drain(&mut self, services: &[Service], ready: u64) -> Vec<u64> {
        let mut ended = Vec::new();
        self.session.drain(ready & self.bits[0] != 0, |event| {
            super::sessions::observe_session(services, event.publisher, &event.topic, &event.value);
        });
        self.end.drain(ready & self.bits[1] != 0, |event| {
            if let Some(session) =
                super::sessions::observe_end(services, event.publisher, &event.value)
            {
                ended.push(session);
            }
        });
        self.provision.drain(ready & self.bits[2] != 0, |event| {
            super::provisioning::observe(services, event.publisher, &event.value);
        });
        ended
    }
}
