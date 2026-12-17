//! `init`'s retained `system/events/service/<name>` events, followed through
//! a [`central::Feed`] (the generated typed subscription).
//!
//! The feed's notification sits in `healthd`'s wait set beside its
//! requests: an idle service does not wake. The feed is made once `messengerd` serves
//! (`healthd` can start first, so the loop wakes at [`Feed::next_retry`]
//! until then), and the broker's replay of the retained rows seeds the table.

use alloc::string::String;
use alloc::vec::Vec;

use user::central::{self, Feed};
use user::messenger::services;
use user::messenger::waitset::WaitSet;

use super::aggregate::apply_state;
use super::HealthRow;

/// The service-event feed.
pub(crate) struct ServiceFeed(Feed<services::ServiceEvent>);

impl ServiceFeed {
    pub(crate) const fn new() -> ServiceFeed {
        // Every service: the `+` wildcard of the declared pattern.
        ServiceFeed(Feed::new(|bus| {
            services::init::wire::subscribe_system_events_service(bus, "+")
        }))
    }

    /// Make the feed if it is missing.
    pub(crate) fn ensure(&mut self) {
        self.0.ensure();
    }

    /// Whether the feed is not there yet (the loop then wakes to try again).
    pub(crate) fn missing(&self) -> bool {
        self.0.missing()
    }

    /// Keep `set` watching the feed under `token` ([`Feed::watch`]).
    pub(crate) fn watch(&mut self, set: &mut WaitSet, token: u64) {
        self.0.watch(set, token);
    }

    /// The tick to try making a missing feed again.
    pub(crate) fn next_retry(&self) -> Option<u64> {
        self.0.next_retry()
    }

    /// Apply every `system/events/service/<name>` event in the ring; `woke`:
    /// the wait reported the feed's notification.
    pub(crate) fn drain(
        &mut self,
        woke: bool,
        rows: &mut Vec<HealthRow>,
        broker: &mut central::Publisher,
        summary_state: &mut Option<(String, String)>,
    ) {
        self.0.drain(woke, |event| {
            // The broker owns the topic, so its service name is trusted over
            // any payload field.
            if let Some(name) = services::service_event_name(&event.topic) {
                apply_state(rows, name, &event.value, broker, summary_state);
            }
        });
    }
}
