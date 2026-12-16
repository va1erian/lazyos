//! Delivery into rings: what a turn writes, when it wakes the subscriber,
//! the stall and `Kick`, `latest` in a ring, and reaping a gone subscriber.

use alloc::vec;

use crate::fake_sink::Fake;
use crate::tests::{app, filter, publish, sys, t, B};
use crate::*;

/// Subscribe app `owner` with a ring of `capacity` events.
fn ringed(broker: &mut B, owner: u64, text: &str, qos: Qos, capacity: usize) -> (u64, Fake) {
    let fake = Fake::with_capacity(capacity);
    let id = broker
        .subscribe(app(owner), filter(text), qos, fake.clone())
        .map_err(|(why, _)| why)
        .expect("subscribe");
    (id, fake)
}

fn sequences(fake: &Fake) -> vec::Vec<u64> {
    fake.0.borrow().events.iter().map(|e| e.sequence).collect()
}

#[test]
fn a_burst_is_written_in_one_turn_and_wakes_once() {
    let mut broker = B::new();
    let (_, ring) = ringed(&mut broker, 1, "a", Qos::Buffered(16), 8);
    ring.0.borrow_mut().armed = true;
    for _ in 0..5 {
        publish(&mut broker, "a", 9, 10, false);
    }
    assert!(
        sequences(&ring).is_empty(),
        "nothing is written before the turn ends"
    );
    broker.fill();
    assert_eq!(sequences(&ring).len(), 5);
    assert_eq!(ring.0.borrow().signals, 1, "one wake for the burst");
    assert_eq!(broker.bytes_used(), 0, "a written event leaves the broker");
    // Not armed again: the next burst is written without a wake.
    publish(&mut broker, "a", 9, 10, false);
    broker.fill();
    assert_eq!(ring.0.borrow().signals, 1);
    broker.audit().unwrap();
}

#[test]
fn a_retained_value_reaches_a_new_ring_at_the_end_of_the_turn() {
    let mut broker = B::new();
    publish(&mut broker, "s/theme", 3, 4, true);
    let (_, ring) = ringed(&mut broker, 1, "s/#", Qos::Latest, 4);
    broker.fill();
    let events = ring.drain();
    assert_eq!(events.len(), 1);
    assert!(events[0].retained);
}

#[test]
fn a_full_ring_stalls_once_and_a_kick_writes_the_rest() {
    let mut broker = B::new();
    let (id, ring) = ringed(&mut broker, 1, "a", Qos::Buffered(16), 2);
    for _ in 0..5 {
        publish(&mut broker, "a", 9, 10, false);
    }
    broker.fill();
    assert_eq!(sequences(&ring).len(), 2);
    assert!(ring.0.borrow().stalled);
    assert_eq!(
        ring.0.borrow().signals,
        1,
        "a stall wakes even an unarmed reader"
    );
    // More events while stalled: still queued, no second wake.
    publish(&mut broker, "a", 9, 10, false);
    broker.fill();
    assert_eq!(ring.0.borrow().signals, 1);
    // The subscriber drains, finds the stall and kicks.
    ring.drain();
    ring.0.borrow_mut().stalled = false;
    broker.kick(id, app(1)).unwrap();
    broker.fill();
    assert_eq!(sequences(&ring).len(), 2);
    assert_eq!(broker.subscriptions[0].queued(), 2);
    assert_eq!(broker.kick(id, app(2)), Err(Refusal::NotOwner));
    assert_eq!(broker.kick(99, app(1)), Err(Refusal::NotFound));
    broker.audit().unwrap();
}

#[test]
fn latest_keeps_one_event_in_the_ring_and_the_newest_behind_it() {
    let mut broker = B::new();
    let (id, ring) = ringed(&mut broker, 1, "a", Qos::Latest, 8);
    for _ in 0..4 {
        publish(&mut broker, "a", 9, 10, false);
        broker.fill();
    }
    let first = sequences(&ring);
    assert_eq!(first.len(), 1, "latest writes only into an empty ring");
    assert_eq!(broker.subscriptions[0].queued(), 1, "the newest waits");
    ring.drain();
    ring.0.borrow_mut().stalled = false;
    broker.kick(id, app(1)).unwrap();
    broker.fill();
    let second = sequences(&ring);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0], first[0] + 3, "the reader got the newest value");
}

#[test]
fn an_event_the_ring_cannot_hold_is_dropped_not_stalled() {
    let mut broker = B::new();
    let (_, ring) = ringed(&mut broker, 1, "a", Qos::Buffered(4), 4);
    ring.0.borrow_mut().max_payload = 100;
    publish(&mut broker, "a", 9, 500, false);
    publish(&mut broker, "a", 9, 10, false);
    broker.fill();
    assert_eq!(sequences(&ring).len(), 1);
    assert_eq!(broker.subscriptions[0].drops, 1);
    assert!(!ring.0.borrow().stalled);
}

#[test]
fn a_gone_subscriber_is_removed_at_its_next_wake_with_its_bytes() {
    let mut broker = B::new();
    let (_, ring) = ringed(&mut broker, 1, "a", Qos::Buffered(8), 0);
    publish(&mut broker, "a", 9, 300, false);
    assert!(broker.bytes_of(&t(1)) > 0);
    ring.0.borrow_mut().alive = false;
    broker.fill();
    assert!(broker.subscriptions.is_empty());
    assert_eq!(broker.bytes_of(&t(1)), 0);
    broker.audit().unwrap();
}

#[test]
fn a_corrupt_ring_removes_its_subscription() {
    let mut broker = B::new();
    let (_, ring) = ringed(&mut broker, 1, "a", Qos::Latest, 4);
    ring.0.borrow_mut().corrupt = true;
    publish(&mut broker, "a", 9, 10, false);
    broker.fill();
    assert!(broker.subscriptions.is_empty());
}

/// A subscriber that died on a quiet topic is never woken, so nothing finds
/// it until its tenant (or the table) runs out of room: then the broker
/// probes and reaps before it refuses.
#[test]
fn a_full_share_reaps_dead_subscriptions_before_refusing() {
    let mut broker = B::new();
    let mut rings = vec::Vec::new();
    for _ in 0..TENANT_SUBSCRIPTIONS {
        rings.push(ringed(&mut broker, 1, "quiet", Qos::Latest, 1).1);
    }
    let refused = broker.subscribe(app(1), filter("a"), Qos::Latest, Fake::with_capacity(1));
    assert_eq!(refused.map_err(|(why, _)| why), Err(Refusal::Busy));
    rings[3].0.borrow_mut().alive = false;
    assert!(broker.try_sub(app(1), filter("a"), Qos::Latest).is_ok());
    assert_eq!(broker.owned_by(&t(1)), TENANT_SUBSCRIPTIONS);
}

#[test]
fn a_full_table_reaps_dead_subscriptions_before_refusing() {
    let mut broker = B::new();
    let mut first = None;
    let mut owner = 2;
    while broker.subscriptions.len() < MAX_SUBSCRIPTIONS {
        let client = if broker.subscriptions.len() < MAX_SUBSCRIPTIONS - SYSTEM_SUBSCRIPTION_RESERVE
        {
            app(owner)
        } else {
            sys(owner)
        };
        let fake = Fake::with_capacity(1);
        broker
            .subscribe(client, filter("q"), Qos::Latest, fake.clone())
            .map_err(|(why, _)| why)
            .expect("room");
        first.get_or_insert(fake);
        if broker.owned_by(&client.tenant) >= TENANT_SUBSCRIPTIONS {
            owner += 1;
        }
    }
    assert!(broker.try_sub(sys(1), filter("a"), Qos::Latest).is_err());
    first.unwrap().0.borrow_mut().alive = false;
    assert!(broker.try_sub(sys(1), filter("a"), Qos::Latest).is_ok());
}

#[test]
fn probing_in_turn_reaps_a_dead_subscriber_of_a_quiet_topic() {
    let mut broker = B::new();
    let mut rings = vec::Vec::new();
    for owner in 1..=5 {
        rings.push(ringed(&mut broker, owner, "quiet", Qos::Latest, 4).1);
    }
    rings[3].0.borrow_mut().alive = false;
    // Nothing is published: only the probe can find it, within one round.
    for _ in 0..5 {
        broker.probe();
    }
    assert_eq!(broker.subscriptions.len(), 4);
    assert!(broker
        .subscriptions
        .iter()
        .all(|sub| sub.sink.0.borrow().alive));
    broker.audit().unwrap();
    // A live table is left alone, and an empty one is no work.
    for _ in 0..10 {
        broker.probe();
    }
    assert_eq!(broker.subscriptions.len(), 4);
    let mut empty = B::new();
    empty.probe();
}
