//! The topics `logd` records: the central broker's `system/events/#` (the
//! services' state events, login, package and clipboard records, ...) and
//! `system/health/+` (`healthd`'s rows), plus two sampled counters (fabric
//! denials and the central queues' drops).
//!
//! Every feed has a wake source in `logd`'s wait set (P7.2): each central
//! subscription's notification, which the broker signals when it writes
//! events into a ring `logd` emptied.
//! The denial counters have none (the kernel's audit ring is written under
//! locks a wake may not take), so they are sampled on every wake and on a slow
//! fallback timer.

use alloc::format;
use alloc::string::String;

use libmessenger::client::Deadline;
use user::central;
use user::messenger::waitset::WaitSet;
use user::messenger::{self, services, topics_client};

use crate::log::Log;
use crate::payload;

/// How often the fabric audit counters are sampled when nothing else wakes
/// `logd` (it samples them on every wake too).
pub(super) const DENIAL_FALLBACK_TICKS: u64 = 1000;
/// How soon to try again while a feed cannot be attached (its broker is not
/// up yet).
pub(super) const CONNECT_RETRY_TICKS: u64 = 10;
/// Queue depth for the central feeds. `Latest` (depth one) would let the
/// broker silently overwrite an event that arrives before this loop drains
/// it; buffering gives the drain real headroom, with any overflow still
/// counted and logged (see [`Feed::poll_overflow`]) rather than silently
/// lost.
const CENTRAL_QUEUE_DEPTH: u32 = topics_client::Qos::MAX_DEPTH;
/// Waits of the shutdown's last look for events still on their way, and
/// how long each may take: at most 80 ms in all, and nothing when the
/// broker has nothing more.
const LAST_LOOKS: usize = 4;
const LAST_LOOK_MS: u64 = 10;
/// The platform's events: every `system/events/...` topic.
const EVENTS_FILTER: &str = "system/events/#";

/// The wait-set token of the `system/events/#` feed (the service's own
/// endpoint is token 0).
pub(super) const EVENTS_TOKEN: u64 = 1;
/// The wait-set token of the `system/health/+` feed.
pub(super) const HEALTH_TOKEN: u64 = 2;

/// One central subscription, watched in the loop's wait set under `token`.
struct Feed {
    filter: String,
    token: u64,
    subscription: Option<central::Subscription>,
    drops: u64,
}

impl Feed {
    fn new(filter: String, token: u64) -> Feed {
        Feed {
            filter,
            token,
            subscription: None,
            drops: 0,
        }
    }

    /// Subscribe with a queue deep enough to drain at leisure, and watch it.
    fn attach(&mut self, bus: &mut central::Bus, set: &mut WaitSet) -> messenger::Result<()> {
        let mut subscription = bus.subscribe_with_qos(
            &self.filter,
            topics_client::Qos::Buffered(CENTRAL_QUEUE_DEPTH),
        )?;
        subscription.watch(set, self.token)?;
        self.subscription = Some(subscription);
        self.drops = 0;
        Ok(())
    }

    /// Move every event in the ring into the log; reading it out arms the
    /// ring for the next wake. `false` when the feed died.
    fn drain(&mut self, log: &mut Log) -> bool {
        let Some(sub) = self.subscription.as_mut() else {
            return true;
        };
        loop {
            match sub.try_next() {
                Ok(Some(event)) => log.append(
                    &event.topic,
                    &payload::describe(&event.topic, &event.payload),
                ),
                Ok(None) => return true,
                Err(_) => {
                    // It leaves the wait set as it drops; attached afresh.
                    self.subscription = None;
                    return false;
                }
            }
        }
    }

    /// Append an overflow record when the drop counter advances, so a
    /// `Buffered` queue that still overran (a burst larger than
    /// [`CENTRAL_QUEUE_DEPTH`]) leaves its own trace in the log. Drops only
    /// happen when events arrive, which signals the feed: checked there.
    fn poll_overflow(&mut self, log: &mut Log) {
        let Some(subscriber) = &self.subscription else {
            return;
        };
        let Ok(stats) = subscriber.stats() else {
            return;
        };
        if stats.drops <= self.drops {
            return;
        }
        let delta = stats.drops - self.drops;
        self.drops = stats.drops;
        let detail = format!(
            "filter={} dropped={delta} total_drops={} qos={} depth={} queued={}",
            self.filter, stats.drops, stats.qos, stats.depth, stats.queued
        );
        log.append(logstore::source::OVERFLOW_TOPIC, &detail);
    }
}

/// Every feed: a cached bus endpoint plus the attached subscriptions, so a
/// failed subscribe retries without resolving a new handle every loop.
pub(super) struct Feeds {
    central: Option<central::Bus>,
    events: Feed,
    health: Feed,
    central_warned: bool,
    /// Whether the evidence line for every feed attached was written.
    central_announced: bool,
    audit: Option<(u64, u64, u64)>,
    // Reused snapshot buffer for the fabric counters.
    stats_buffer: alloc::vec::Vec<u8>,
}

impl Feeds {
    pub(super) fn new() -> Feeds {
        // The declared `system/health/{name}` pattern with its `+` wildcard;
        // it also matches the literal `summary` topic.
        let health = services::health::wire::filter_system_health("+").unwrap_or_default();
        Feeds {
            central: None,
            events: Feed::new(String::from(EVENTS_FILTER), EVENTS_TOKEN),
            health: Feed::new(health, HEALTH_TOKEN),
            central_warned: false,
            central_announced: false,
            audit: None,
            stats_buffer: alloc::vec![0u8; messenger::FabricStats::SIZE],
        }
    }

    /// Subscribe to whatever feed is not attached yet, watching it in `set`;
    /// `true` when all are.
    pub(super) fn connect(&mut self, set: &mut WaitSet) -> bool {
        if self.attached() {
            return true;
        }
        if self.central.is_none() {
            match central::Bus::connect() {
                Ok(bus) => self.central = Some(bus),
                Err(error) => {
                    warn_once(
                        &mut self.central_warned,
                        "broker unavailable",
                        error.message(),
                    );
                    return false;
                }
            }
        }
        for feed in [&mut self.events, &mut self.health] {
            let Some(bus) = &mut self.central else {
                break;
            };
            if feed.subscription.is_some() || feed.filter.is_empty() {
                continue;
            }
            if let Err(error) = feed.attach(bus, set) {
                // The bus itself may be the reason the subscribe failed (e.g.
                // the broker restarted); drop it too so the next attempt
                // resolves a fresh one instead of retrying a dead handle.
                self.central = None;
                warn_once(
                    &mut self.central_warned,
                    "subscribe failed",
                    error.message(),
                );
                break;
            }
        }
        let attached = self.attached();
        if attached && !self.central_announced {
            // Evidence that the central subscriptions stand (their event
            // rings made and handed to the broker), for the boot harnesses.
            self.central_announced = true;
            let feeds = [&self.events, &self.health]
                .into_iter()
                .filter(|feed| feed.subscription.is_some())
                .count();
            user::trace::line!(user::trace::Channel::Logd, "CENTRAL:READY feeds={feeds}");
        }
        attached
    }

    /// The tick to read again for a refused kick, if one is owed.
    pub(super) fn retry_at(&self) -> Option<u64> {
        [&self.events, &self.health]
            .into_iter()
            .filter_map(|feed| feed.subscription.as_ref()?.retry_at())
            .min()
    }

    /// Read a feed that owes a kick, though the wait did not report it.
    pub(super) fn retry(&mut self, log: &mut Log) {
        for token in [EVENTS_TOKEN, HEALTH_TOKEN] {
            let feed = match token {
                EVENTS_TOKEN => &self.events,
                _ => &self.health,
            };
            if feed
                .subscription
                .as_ref()
                .is_some_and(|sub| sub.retry_at().is_some())
            {
                self.take(token, log);
            }
        }
    }

    fn attached(&self) -> bool {
        self.events.subscription.is_some() && self.health.subscription.is_some()
    }

    /// Take into the log what the wait reported for the feed under `token`:
    /// its notification's word first, then the ring.
    pub(super) fn take(&mut self, token: u64, log: &mut Log) {
        let feed = match token {
            EVENTS_TOKEN => &mut self.events,
            HEALTH_TOKEN => &mut self.health,
            _ => return,
        };
        if let Some(sub) = &mut feed.subscription {
            sub.ready();
        }
        if feed.drain(log) {
            feed.poll_overflow(log);
        } else {
            // The broker restarted: attach afresh through a new bus.
            self.central = None;
        }
    }

    /// Move every event the rings hold into the log (the shutdown's last
    /// look), then wait a little for what the broker still holds: a ring
    /// that stalled is refilled a turn after the drain's kick, and the
    /// other services are publishing their stop events now.
    pub(super) fn drain_all(&mut self, log: &mut Log) {
        for feed in [&mut self.events, &mut self.health] {
            feed.drain(log);
            for _ in 0..LAST_LOOKS {
                let Some(sub) = feed.subscription.as_mut() else {
                    break;
                };
                let Ok(Some(event)) = sub.recv(Deadline::millis(LAST_LOOK_MS)) else {
                    break;
                };
                log.append(
                    &event.topic,
                    &payload::describe(&event.topic, &event.payload),
                );
                feed.drain(log);
            }
        }
    }

    /// Append a record when the fabric audit counters advance.
    pub(super) fn poll_denials(&mut self, log: &mut Log) {
        let Ok(stats) = messenger::fabric_stats_with(&mut self.stats_buffer) else {
            return;
        };
        let counter = (stats.audit_total, stats.audit_denies, stats.audit_last_hash);
        if self.audit.is_some_and(|previous| previous == counter) {
            return;
        }
        // The first sample only establishes a baseline unless denials already
        // happened; later samples record the delta of the fabric audit ring.
        if self.audit.is_some() || counter.0 > 0 {
            let detail = format!(
                "audit_total={} denies={} allows={} last_hash=0x{:016x}",
                stats.audit_total, stats.audit_denies, stats.audit_allows, stats.audit_last_hash
            );
            log.append(logstore::source::DENIAL_TOPIC, &detail);
        }
        self.audit = Some(counter);
    }
}

/// Say once (`warned`) that the central subscriptions wait: they are
/// retried until they stand (`CENTRAL:READY`).
fn warn_once(warned: &mut bool, what: &str, message: &str) {
    if !*warned {
        *warned = true;
        user::trace::line!(
            user::trace::Channel::Logd,
            "CENTRAL:RETRY {what}: {message}"
        );
    }
}
