//! Soak tests: many task slots, some of them changing tenant under the
//! broker's feet (an exited task's slot is reused by another app), driving
//! random publish / subscribe / unsubscribe / drain / kick / death cycles, with
//! the ledger audited against the tables after every step and required to
//! return exactly to zero when everything is released.

use alloc::vec;
use alloc::vec::Vec;

use crate::fake_sink::Fake;
use crate::tenant::Tenant;
use crate::tests::{filter, sys, B};
use crate::*;

/// A tiny deterministic generator (xorshift), so a failure replays.
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const FILTERS: [&str; 6] = ["t/#", "t/+", "t/a", "t/b/#", "u/+/x", "#"];
const TOPICS: [&str; 6] = ["t/a", "t/b", "t/b/c", "u/q/x", "u/r/x", "v"];

fn qos(rng: &mut Rng) -> Qos {
    match rng.below(2) {
        0 => Qos::Latest,
        _ => Qos::Buffered(1 + rng.below(80) as u32),
    }
}

/// Task slots `1..=SLOTS`.
const SLOTS: u64 = 40;
/// Apps a slot may belong to: fewer than the slots, so tenants have many
/// threads (the case the budgets are keyed for).
const APPS: u64 = 8;

/// An app tenant of the random world.
fn app_tenant(app: u64) -> Tenant {
    Tenant::App {
        label: 1 + app as u32,
        uid: 1000,
        session: 1,
    }
}

/// Who each slot currently is. Slots `1..=4` start as platform tasks, the
/// rest as threads of a few apps.
struct World {
    clients: Vec<Client>,
}

impl World {
    fn new() -> Self {
        let clients = (0..=SLOTS)
            .map(|slot| {
                if slot <= 4 {
                    sys(slot)
                } else {
                    Client::new(slot, app_tenant(slot % APPS))
                }
            })
            .collect();
        World { clients }
    }

    /// The task in `slot` exits and an unrelated one takes the slot: another
    /// app, or a platform task. Whatever the old one left stays behind.
    fn reuse(&mut self, slot: u64, rng: &mut Rng) {
        let tenant = match rng.below(6) {
            0 => Tenant::Platform(slot),
            n => app_tenant(n + rng.below(APPS)),
        };
        self.clients[slot as usize] = Client::new(slot, tenant);
    }
}

/// What must hold at every step, whatever happened.
fn invariants(broker: &B) {
    broker.audit().expect("ledger matches the tables");
    assert!(broker.bytes_used() <= MAX_BYTES);
    let mut apps = 0;
    for (tenant, account) in &broker.accounts {
        if tenant.is_platform() {
            assert!(account.bytes <= SYSTEM_TENANT_BYTES, "{tenant:?} over cap");
            assert!(broker.owned_by(tenant) <= SYSTEM_TENANT_SUBSCRIPTIONS);
        } else {
            apps += account.bytes;
            assert!(account.bytes <= TENANT_BYTES, "{tenant:?} over its cap");
            assert!(account.retained <= TENANT_RETAINED, "{tenant:?} retained");
        }
    }
    assert!(
        apps <= MAX_BYTES - SYSTEM_RESERVE,
        "apps passed the reserve"
    );
    let mut held = alloc::collections::BTreeMap::new();
    for sub in &broker.subscriptions {
        *held.entry(sub.tenant).or_insert(0usize) += 1;
    }
    for (tenant, count) in held {
        if !tenant.is_platform() {
            assert!(count <= TENANT_SUBSCRIPTIONS, "{tenant:?} subscriptions");
        }
    }
    let app_subs = broker
        .subscriptions
        .iter()
        .filter(|s| !s.tenant.is_platform())
        .count();
    assert!(app_subs <= MAX_SUBSCRIPTIONS - SYSTEM_SUBSCRIPTION_RESERVE);
    let app_rows = broker
        .retained
        .iter()
        .filter(|r| !r.tenant.is_platform())
        .count();
    assert!(app_rows <= MAX_TOPICS - SYSTEM_TOPIC_RESERVE);
}

/// Subscription ids the client in `slot` may touch.
fn mine(broker: &B, client: Client) -> Vec<u64> {
    broker
        .subscriptions
        .iter()
        .filter(|s| s.client() == client)
        .map(|s| s.id)
        .collect()
}

/// A random subscription of `client`'s, if it has one.
fn pick(broker: &B, client: Client, rng: &mut Rng) -> Option<u64> {
    let ids = mine(broker, client);
    ids.get(rng.below(ids.len().max(1) as u64) as usize)
        .copied()
}

/// The subscriber of `id` reads its ring, and kicks the broker if the ring
/// stalled, as `central::Subscription` does.
fn drain(broker: &mut B, id: u64, client: Client) {
    let ring = broker.ring(id);
    ring.drain();
    let stalled = core::mem::take(&mut ring.0.borrow_mut().stalled);
    if stalled {
        broker.kick(id, client).expect("own subscription");
    }
}

fn step(broker: &mut B, world: &mut World, rng: &mut Rng) {
    let slot = 1 + rng.below(SLOTS);
    let client = world.clients[slot as usize];
    match rng.below(12) {
        0 | 1 => {
            let f = filter(FILTERS[rng.below(FILTERS.len() as u64) as usize]);
            let sink = Fake::with_capacity(rng.below(6) as usize);
            if let Ok(id) = broker.subscribe(client, f, qos(rng), sink) {
                // A lost reply rolls the subscription back.
                if rng.below(5) == 0 {
                    broker.rollback(id, client);
                }
            }
        }
        2 => {
            if let Some(id) = pick(broker, client, rng) {
                broker.remove(id, client).expect("own subscription");
            }
        }
        3..=6 => {
            let topic = TOPICS[rng.below(TOPICS.len() as u64) as usize];
            let len = match rng.below(4) {
                0 => 1,
                1 => 200,
                2 => 3000,
                _ => 8192,
            };
            let retained = rng.below(4) == 0;
            let topic = if retained {
                // Spread retained values over many topics so budgets bind.
                alloc::format!("{topic}/{}", rng.below(90))
            } else {
                alloc::string::String::from(topic)
            };
            if !valid_topic(&topic) {
                return;
            }
            let _ = broker.publish(&topic, client, vec![3u8; len], retained);
        }
        7 | 8 => {
            if let Some(id) = pick(broker, client, rng) {
                drain(broker, id, client);
            }
        }
        9 => {
            // A subscriber dies (its notification closes) or scribbles on
            // its ring: the broker finds out at its next write or wake.
            let ids: Vec<u64> = broker.subscriptions.iter().map(|s| s.id).collect();
            if let Some(id) = ids.get(rng.below(ids.len().max(1) as u64) as usize) {
                let ring = broker.ring(*id);
                let mut ring = ring.0.borrow_mut();
                if rng.below(2) == 0 {
                    ring.alive = false;
                } else {
                    ring.corrupt = true;
                }
            }
        }
        10 => world.reuse(slot, rng),
        _ => {
            if let Some(id) = pick(broker, client, rng) {
                broker.kick(id, client).expect("own subscription");
            }
        }
    }
    // The end of a messengerd turn.
    broker.fill();
}

/// What the rings must show: never past their capacity, and a `latest`
/// subscription never more than one event behind.
fn ring_invariants(broker: &B) {
    for sub in &broker.subscriptions {
        let ring = sub.sink.0.borrow();
        assert!(ring.events.len() <= ring.capacity);
        if sub.qos == Qos::Latest {
            assert!(ring.events.len() <= 1, "latest keeps one event in the ring");
        }
    }
}

#[test]
fn random_traffic_keeps_the_ledger_exact_and_within_budget() {
    for seed in 1..=4u64 {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed);
        let mut broker = B::new();
        let mut world = World::new();
        for _ in 0..30_000 {
            step(&mut broker, &mut world, &mut rng);
            // The audit walks every queue, and it runs after every step.
            invariants(&broker);
            ring_invariants(&broker);
        }
        // Release every subscription: only the retained values remain.
        let all: Vec<(u64, Client)> = broker
            .subscriptions
            .iter()
            .map(|s| (s.id, s.client()))
            .collect();
        for (id, client) in all {
            broker.remove(id, client).expect("own subscription");
        }
        invariants(&broker);
        assert!(broker.subscriptions.is_empty());
        let retained: usize = broker.accounts.values().map(|a| a.bytes).sum();
        assert_eq!(retained, broker.bytes_used(), "only retained bytes remain");
    }
}

#[test]
fn subscribe_publish_unsubscribe_cycles_return_to_exactly_zero() {
    let mut broker = B::new();
    let mut rng = Rng(42);
    for round in 0..20_000u64 {
        let owner = 1 + round % SLOTS;
        let client = World::new().clients[owner as usize];
        let id = broker
            .try_sub(client, filter("t/#"), qos(&mut rng))
            .expect("subscribe");
        for topic in TOPICS.iter().take(3) {
            let len = 1 + rng.below(8192) as usize;
            broker
                .publish(topic, crate::tests::app(owner + 100), vec![1u8; len], false)
                .expect("non-retained publish");
        }
        assert!(broker.bytes_of(&client.tenant) > 0 || broker.subscriptions[0].queued() == 0);
        broker.remove(id, client).expect("remove");
        assert_eq!(broker.bytes_used(), 0, "round {round}");
        assert_eq!(broker.bytes_of(&client.tenant), 0);
    }
    broker.audit().unwrap();
}

#[test]
fn many_slow_subscribers_cannot_push_the_broker_past_its_budget() {
    let mut broker = B::new();
    // The apps' part of the table, nobody ever polls.
    let mut tenants = 0;
    for slot in 0..(MAX_SUBSCRIPTIONS - SYSTEM_SUBSCRIPTION_RESERVE) as u64 {
        let client = crate::tests::app(10 + slot / TENANT_SUBSCRIPTIONS as u64);
        tenants = tenants.max(slot / TENANT_SUBSCRIPTIONS as u64 + 1);
        broker
            .try_sub(client, filter("#"), Qos::Buffered(64))
            .expect("subscribe");
    }
    for round in 0..300 {
        broker
            .publish("t/a", sys(1), vec![9u8; 8192], round % 7 == 0)
            .expect("a platform publisher is never refused by slow readers");
        assert!(broker.bytes_used() <= MAX_BYTES - SYSTEM_RESERVE + SYSTEM_TENANT_BYTES);
    }
    for tenant in 0..tenants {
        assert!(broker.bytes_of(&crate::tests::t(10 + tenant)) <= TENANT_BYTES);
    }
    broker.audit().unwrap();
}
