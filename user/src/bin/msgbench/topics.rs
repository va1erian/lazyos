//! `msgbench`'s topic pass (issue #1047, "Measurements"): what a subscriber
//! sees of the central broker, end to end.
//!
//! ```text
//! msgbench topicsub <index>     a subscriber child: follow the bench topic
//! ```
//!
//! The client starts `S` subscriber children (1, then 8). Each subscribes to
//! [`EVENTS`] the way an application does (`central::Subscription`: park,
//! then drain) and says `ready` on [`CONTROL`]. The client then publishes
//! bursts of `B` events (1, 16, 256), each stamped with the TSC at publish,
//! and waits until every child reports the burst on [`CONTROL`] (`done`, with
//! the latency of every event it received and the TSC of the last one).
//!
//! * `topic_b<B>_s<S>`: publish-to-subscriber latency, every event of every
//!   child (the kernel's `PERF:` percentile format);
//! * `topic_tput_b<B>_s<S>`: events delivered per second (from the first
//!   publish of a burst to the last child's last receive), events delivered
//!   and dropped (the broker's queue overflowed), and stalls (a burst some
//!   child never finished within [`ROUND_TICKS`]: a lost wake).
//!
//! The pass uses the public subscription API only, so it measures whatever
//! delivery mechanism that API sits on.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use user::central::{Bus, Subscription};
use user::messenger::topics_client::Qos;
use user::sys;
use user::trace;

use super::{rdtsc, Micros};

/// The topic the bursts go out on.
const EVENTS: &str = "perf/msgbench/events";
/// The topic children answer on.
const CONTROL: &str = "perf/msgbench/control";
/// Subscriber counts measured.
const SUBSCRIBERS: [usize; 2] = [1, 8];
/// Burst sizes measured, with how many bursts of each.
const BURSTS: [(usize, usize); 3] = [(1, 200), (16, 40), (256, 6)];
/// How long (100 Hz ticks) a burst may take before it counts as a stall.
const ROUND_TICKS: u64 = 300;
/// How long a child waits for its subscription to be told anything at all.
const CHILD_TICKS: u64 = 3_000;
/// The deepest queue the broker grants.
const DEPTH: u32 = Qos::MAX_DEPTH;

/// Event flag: the last event of a burst.
const LAST: u8 = 1;
/// Event flag: the run is over, the child exits.
const QUIT: u8 = 2;
/// Control kind: a child subscribed.
const READY: u8 = 0;
/// Control kind: a child received a burst.
const DONE: u8 = 1;

/// Everything one (burst, subscribers) cell collected.
#[derive(Default)]
struct Cell {
    latencies: Vec<u64>,
    cycles: u64,
    delivered: u64,
    dropped: u64,
    stalls: u64,
}

/// Run the topic pass; `per_us` converts TSC cycles to microseconds (x10).
pub fn run(per_us: u128) -> Result<(), String> {
    let mut bus = Bus::connect_waiting().map_err(|_| "topics: no broker")?;
    let mut control = bus
        .subscribe_with_qos(CONTROL, Qos::Buffered(DEPTH))
        .map_err(|_| "topics: subscribe control")?;
    for &subscribers in &SUBSCRIBERS {
        start_children(subscribers)?;
        wait_ready(&mut control, subscribers)?;
        for &(burst, rounds) in &BURSTS {
            let mut cell = Cell::default();
            for round in 0..rounds {
                one_burst(
                    &mut bus,
                    &mut control,
                    subscribers,
                    burst,
                    round as u32,
                    &mut cell,
                )?;
            }
            report(burst, subscribers, &mut cell, per_us);
        }
        let _ = bus.publish(EVENTS, &event(0, 0, QUIT), false);
        for _ in 0..subscribers {
            let _ = sys::wait(sys::clock() + 500);
        }
    }
    let _ = control.unsubscribe();
    Ok(())
}

/// Spawn `count` subscriber children.
fn start_children(count: usize) -> Result<(), String> {
    for index in 0..count {
        let index = format!("{index}");
        sys::spawn_native(fhs::bin::MSGBENCH, &["topicsub", &index])
            .ok_or_else(|| String::from("topics: spawn"))?;
    }
    Ok(())
}

/// Wait until `count` children said `ready`.
fn wait_ready(control: &mut Subscription, count: usize) -> Result<(), String> {
    let mut ready = 0;
    let until = sys::clock() + CHILD_TICKS;
    while ready < count {
        if sys::clock() >= until {
            return Err(format!("topics: {ready} of {count} subscribers ready"));
        }
        for message in next_messages(control, until) {
            ready += usize::from(message.first() == Some(&READY));
        }
    }
    Ok(())
}

/// Publish one burst and collect every child's `done` for it.
fn one_burst(
    bus: &mut Bus,
    control: &mut Subscription,
    subscribers: usize,
    burst: usize,
    round: u32,
    cell: &mut Cell,
) -> Result<(), String> {
    let first = rdtsc();
    for index in 0..burst {
        let flags = if index + 1 == burst { LAST } else { 0 };
        bus.publish(EVENTS, &event(round, rdtsc(), flags), false)
            .map_err(|_| "topics: publish")?;
    }
    let until = sys::clock() + ROUND_TICKS;
    let mut done = 0;
    let mut last = first;
    while done < subscribers && sys::clock() < until {
        for message in next_messages(control, until) {
            let Some((child_round, last_tsc, latencies)) = parse_done(&message) else {
                continue;
            };
            if child_round != round {
                continue; // a late answer to a burst that already stalled
            }
            done += 1;
            last = last.max(last_tsc);
            cell.delivered += latencies.len() as u64;
            cell.dropped += burst.saturating_sub(latencies.len()) as u64;
            cell.latencies.extend(latencies);
        }
    }
    cell.stalls += (subscribers - done) as u64;
    cell.cycles += last.wrapping_sub(first);
    Ok(())
}

/// Print one cell's two `PERF:` lines.
fn report(burst: usize, subscribers: usize, cell: &mut Cell, per_us: u128) {
    let us = |cycles: u64| Micros((cycles as u128 * 10 / per_us) as u64);
    let samples = &mut cell.latencies;
    samples.sort_unstable();
    let name = format!("b{burst}_s{subscribers}");
    if !samples.is_empty() {
        let pick = |permille: usize| samples[((samples.len() - 1) * permille) / 1000];
        let sum: u128 = samples.iter().map(|&value| value as u128).sum();
        let mean = (sum / samples.len() as u128) as u64;
        trace::print!(
            trace::Channel::Perf,
            "topic_{name}:n={} p50_us={} p90_us={} p99_us={} max_us={} mean_us={}",
            samples.len(),
            us(pick(500)),
            us(pick(900)),
            us(pick(990)),
            us(samples[samples.len() - 1]),
            us(mean)
        );
    }
    let per_s = cell.delivered as u128 * per_us * 1_000_000 / (cell.cycles.max(1) as u128);
    trace::print!(
        trace::Channel::Perf,
        "topic_tput_{name}:events_per_s={per_s} delivered={} dropped={} stalls={}",
        cell.delivered,
        cell.dropped,
        cell.stalls
    );
}

/// The payloads queued on `subscription` now, parking until `until` (an
/// absolute tick) for the first: what an application loop does.
fn next_messages(subscription: &mut Subscription, until: u64) -> Vec<Vec<u8>> {
    let mut messages = Vec::new();
    if !matches!(subscription.park(Some(until)), Ok(true)) {
        return messages;
    }
    while let Ok(Some(event)) = subscription.recv(libmessenger::client::Deadline::Poll) {
        messages.push(event.payload);
    }
    messages
}

/// An event payload: the burst, the publish TSC, the flags.
fn event(round: u32, tsc: u64, flags: u8) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(13);
    bytes.extend_from_slice(&round.to_le_bytes());
    bytes.extend_from_slice(&tsc.to_le_bytes());
    bytes.push(flags);
    bytes
}

/// A `done` control payload: kind, burst, last receive TSC, latencies.
fn parse_done(bytes: &[u8]) -> Option<(u32, u64, Vec<u64>)> {
    if bytes.first() != Some(&DONE) || bytes.len() < 13 || !(bytes.len() - 13).is_multiple_of(4) {
        return None;
    }
    let round = u32::from_le_bytes(bytes[1..5].try_into().ok()?);
    let last = u64::from_le_bytes(bytes[5..13].try_into().ok()?);
    let latencies = bytes[13..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk) as u64)
        .collect();
    Some((round, last, latencies))
}

// ---------------------------------------------------------------------------
// Subscriber child
// ---------------------------------------------------------------------------

/// The subscriber child: follow [`EVENTS`] until the client says quit.
pub fn subscriber() -> u32 {
    match follow() {
        Ok(()) => 0,
        Err(message) => {
            trace::print!(trace::Channel::Msgbench, "FAIL:{message}");
            1
        }
    }
}

fn follow() -> Result<(), String> {
    let mut bus = Bus::connect_waiting().map_err(|_| "subscriber: no broker")?;
    let mut events = bus
        .subscribe_with_qos(EVENTS, Qos::Buffered(DEPTH))
        .map_err(|_| "subscriber: subscribe")?;
    // The doorbell exists before the client is told to publish.
    events.bell().map_err(|_| "subscriber: bell")?;
    bus.publish(CONTROL, &[READY], false)
        .map_err(|_| "subscriber: ready")?;
    let mut latencies: Vec<u32> = Vec::new();
    loop {
        let until = sys::clock() + CHILD_TICKS;
        let messages = next_messages(&mut events, until);
        if messages.is_empty() && sys::clock() >= until {
            return Err(String::from("subscriber: nothing arrived"));
        }
        let now = rdtsc();
        for message in messages {
            let Some((round, tsc, flags)) = parse_event(&message) else {
                continue;
            };
            if flags & QUIT != 0 {
                return Ok(());
            }
            latencies.push(now.wrapping_sub(tsc).min(u32::MAX as u64) as u32);
            if flags & LAST != 0 {
                let done = done_payload(round, now, &latencies);
                let _ = bus.publish(CONTROL, &done, false);
                latencies.clear();
            }
        }
    }
}

fn parse_event(bytes: &[u8]) -> Option<(u32, u64, u8)> {
    if bytes.len() != 13 {
        return None;
    }
    let round = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    let tsc = u64::from_le_bytes(bytes[4..12].try_into().ok()?);
    Some((round, tsc, bytes[12]))
}

fn done_payload(round: u32, last: u64, latencies: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(13 + latencies.len() * 4);
    bytes.push(DONE);
    bytes.extend_from_slice(&round.to_le_bytes());
    bytes.extend_from_slice(&last.to_le_bytes());
    for latency in latencies {
        bytes.extend_from_slice(&latency.to_le_bytes());
    }
    bytes
}
