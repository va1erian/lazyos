//! The subscriber against a scripted broker: wire goldens, errors and the
//! ring reads (notifications and the lifecycle are in `lifecycle_tests`).

use libmessenger::{flags, Parcel};
use messenger_generated::os_lazy_messenger_topics_v1 as topics;

use super::test_fake::Fake;
use super::{wire, Qos, SubId, Subscriber, MAX_DRAIN};

const ETIMEDOUT: i64 = 110;

pub(super) type Client = Subscriber<Fake>;

pub(super) fn client() -> Client {
    Subscriber::with_transport(Fake::new())
}

pub(super) fn subscribed(client: &mut Client, qos: Qos) -> SubId {
    client.subscribe("a/#", qos, 8).expect("subscribe")
}

fn decoded(request: &[u8]) -> Parcel {
    Parcel::decode(request).expect("well-formed request")
}

// -- Wire goldens ------------------------------------------------------------

#[test]
fn requests_match_the_generated_wire_functions() {
    let mut c = client();
    let id = c.subscribe("system/+/up", Qos::Buffered, 12).unwrap();
    let notify = c.notify_of(id).unwrap();
    c.stats(id).unwrap();
    c.drain(id, 1);
    c.unsubscribe(id).unwrap();
    let requests: Vec<Parcel> = c.transport.requests.iter().map(|r| decoded(r)).collect();

    // A drain is no call: only subscribe, stats and unsubscribe went out.
    let methods: Vec<u32> = requests.iter().map(|p| p.header.method).collect();
    assert_eq!(
        methods,
        [
            topics::METHOD_SUBSCRIBE,
            topics::METHOD_STATS,
            topics::METHOD_UNSUBSCRIBE,
        ]
    );
    for parcel in &requests {
        assert_eq!(parcel.header.interface_id, topics::INTERFACE_ID);
        assert_eq!(parcel.header.flags, flags::SYNC | flags::ALLOW_NESTED);
        assert_eq!(parcel.header.version, libmessenger::VERSION);
    }
    // Subscribe carries the ring (a buffer) and the notification's signal
    // end, which is the end the client did not keep.
    let args = topics::decode_subscribe_args(&requests[0].body, &requests[0].objects).unwrap();
    assert_eq!(
        (args.filter.as_str(), args.qos, args.depth),
        ("system/+/up", topics::QOS_BUFFERED, 12)
    );
    assert_eq!(requests[0].objects.len(), 2);
    assert_eq!(
        args.events.len as usize,
        eventring::ring_bytes(eventring::DEFAULT_CAPACITY)
    );
    assert_ne!(args.notify, notify);
    let resent = topics::encode_subscribe_args(&args).unwrap();
    assert_eq!(requests[0].body, resent.0);
    let by_id =
        topics::encode_unsubscribe_args(&topics::UnsubscribeArgs { subscription: id.0 }).unwrap();
    assert_eq!(requests[1].body, by_id);
    assert_eq!(requests[2].body, by_id);
}

#[test]
fn a_kick_is_one_way_and_names_the_subscription() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Buffered);
    c.transport.flood(id.0, 2000);
    // The kick goes when a read finds the stalled ring empty.
    while c.transport.kicks == 0 {
        assert!(c.drain(id, usize::MAX).error.is_none());
    }
    let kick = c.transport.requests.last().map(|r| decoded(r)).unwrap();
    assert_eq!(kick.header.method, topics::METHOD_KICK);
    assert_eq!(kick.header.flags, flags::ONE_WAY);
    let args = topics::decode_kick_args(&kick.body).unwrap();
    assert_eq!(args.subscription, id.0);
}

#[test]
fn subscribe_depth_is_clamped_to_the_brokers_range() {
    let mut c = client();
    for (asked, sent) in [(0, 1), (1, 1), (64, 64), (500, 64)] {
        c.subscribe("x", Qos::Buffered, asked).unwrap();
        let last = decoded(c.transport.requests.last().unwrap());
        let args = topics::decode_subscribe_args(&last.body, &last.objects).unwrap();
        assert_eq!(args.depth, sent, "asked {asked}");
    }
    for (qos, code) in [(Qos::Latest, 0), (Qos::Buffered, 1)] {
        assert_eq!(qos.code(), code);
    }
}

#[test]
fn calls_are_bounded_by_their_methods_deadline() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Latest);
    c.stats(id).unwrap();
    c.drain(id, 4);
    let log = &c.transport.log;
    assert_eq!(
        log[0],
        (topics::METHOD_SUBSCRIBE, topics::METHOD_SUBSCRIBE_DEADLINE)
    );
    assert_eq!(
        log[1],
        (topics::METHOD_STATS, topics::METHOD_STATS_DEADLINE)
    );
    assert_eq!(log.len(), 2, "a drain never calls");
}

// -- Error decoding ----------------------------------------------------------

#[test]
fn broker_error_fields_become_negative_errno() {
    let mut c = client();
    for code in [1u32, 2, 13, 22, 110] {
        c.transport.fail.push_back((topics::METHOD_SUBSCRIBE, code));
        assert_eq!(c.subscribe("a", Qos::Latest, 1), Err(-(code as i64)));
    }
    assert!(c.ids().is_empty());

    // A code of zero is still a failure.
    c.transport.fail.push_back((topics::METHOD_SUBSCRIBE, 0));
    assert_eq!(c.subscribe("a", Qos::Latest, 1), Err(-71));

    // A refused subscribe leaves nothing behind: its ring is released and
    // its wait end closed; the signal end went to the broker with the
    // request, so the client does not close it again.
    assert_eq!(c.transport.unmapped.len(), 6);
    assert_eq!(c.transport.closed.len(), 6);

    let id = subscribed(&mut c, Qos::Buffered);
    c.transport.fail.push_back((topics::METHOD_STATS, 13));
    assert_eq!(c.stats(id), Err(-13));
}

#[test]
fn transport_failures_pass_through() {
    let mut c = client();
    c.transport
        .transport_fail
        .push_back((topics::METHOD_SUBSCRIBE, -ETIMEDOUT));
    assert_eq!(c.subscribe("a", Qos::Latest, 1), Err(-ETIMEDOUT));
    c.transport
        .transport_fail
        .push_back((topics::METHOD_SUBSCRIBE, -2));
    assert_eq!(c.subscribe("a", Qos::Latest, 1), Err(-2));
}

#[test]
fn reply_decoding_rejects_malformed_answers() {
    let error = |body: Vec<u8>| {
        let mut p = Parcel::default();
        p.body = body;
        p
    };
    // A subscription id of zero is the absent-field default.
    let zero = topics::encode_subscribe_reply(&topics::SubscribeReply { subscription: 0 });
    assert_eq!(wire::decode_subscription(&error(zero.unwrap())), Err(-71));
    // Not a parcel at all.
    assert_eq!(wire::parse_reply(&[1, 2, 3]).map(drop), Err(-71));
}

// -- Locally refused calls ---------------------------------------------------

#[test]
fn bad_arguments_never_reach_the_broker() {
    let mut c = client();
    assert_eq!(c.subscribe("", Qos::Latest, 1), Err(-22));
    assert_eq!(c.subscribe(&"x".repeat(513), Qos::Latest, 1), Err(-22));
    let ghost = SubId(99);
    assert_eq!(c.stats(ghost).map(drop), Err(-2));
    assert_eq!(c.check(ghost), Err(-2));
    assert_eq!(c.unsubscribe(ghost), Err(-2));
    assert_eq!(c.drain(ghost, 4).error, Some(-2));
    assert_eq!(c.notify_of(ghost), None);
    assert!(c.transport.requests.is_empty());
}

// -- The drain loop ----------------------------------------------------------

#[test]
fn draining_an_empty_ring_is_not_an_error() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Buffered);
    let drained = c.drain(id, 10);
    assert!(drained.events.is_empty());
    assert!(!drained.more && drained.error.is_none());
}

#[test]
fn draining_returns_events_in_order_and_ends_on_an_empty_poll() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Buffered);
    for n in 0..5u8 {
        c.transport.publish(id.0, &format!("a/{n}"), &[n; 4]);
    }
    let drained = c.drain(id, 100);
    assert_eq!(drained.error, None);
    assert!(!drained.more);
    let topics_seen: Vec<&str> = drained.events.iter().map(|e| e.topic.as_str()).collect();
    assert_eq!(topics_seen, ["a/0", "a/1", "a/2", "a/3", "a/4"]);
    assert_eq!(drained.events[2].payload, vec![2u8; 4]);
    assert_eq!(drained.events[2].publisher, 7);
    assert!(drained
        .events
        .windows(2)
        .all(|w| w[0].sequence < w[1].sequence));
    // Read out of local memory: no call after the subscribe.
    assert_eq!(c.transport.log.len(), 1);
}

#[test]
fn a_drain_is_capped_and_says_there_is_more() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Buffered);
    c.transport.flood(id.0, MAX_DRAIN + 44);

    // Asking for less than the hard cap.
    let first = c.drain(id, 10);
    assert_eq!((first.events.len(), first.more), (10, true));
    // Asking for far more than the hard cap still stops at it.
    let second = c.drain(id, usize::MAX);
    assert_eq!((second.events.len(), second.more), (MAX_DRAIN, true));
    assert_eq!(second.events[0].sequence, first.events[9].sequence + 1);
    // The rest, and now the ring is empty.
    let third = c.drain(id, usize::MAX);
    assert_eq!((third.events.len(), third.more), (44 - 10, false));
    // `max == 0` still takes one.
    c.transport.flood(id.0, 3);
    assert_eq!(c.drain(id, 0).events.len(), 1);
}

#[test]
fn a_full_ring_is_refilled_by_the_kick_its_drain_sends() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Buffered);
    // Far more than one ring holds: the broker keeps the rest.
    c.transport.flood(id.0, 3000);
    assert!(!c.transport.subs[&id.0].queue.is_empty());
    let seen = drain_all(&mut c, id);
    assert_eq!(seen.len(), 3000, "every event, none lost or doubled");
    assert!(seen.windows(2).all(|w| w[0] + 1 == w[1]));
    assert!(c.transport.kicks > 0);
}

#[test]
fn a_kick_the_broker_refuses_is_sent_again() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Buffered);
    c.transport.flood(id.0, 3000);
    c.transport.kicks_refused = 1;
    let first = c.drain(id, usize::MAX);
    assert!(first.error.is_none());
    if !first.more {
        assert!(c.kick_owed(), "the refused kick is owed");
        assert!(c.ready().contains(&id), "and the subscription is ready");
    }
    let total = first.events.len() + drain_all(&mut c, id).len();
    assert_eq!(total, 3000);
    assert!(!c.kick_owed());
}

/// Drain as a consumer does: until a read finds nothing, no batch was cut
/// short, no kick is owed and the broker has not signalled (a kick it took
/// refills the ring and signals). The sequences read.
fn drain_all(c: &mut Client, id: SubId) -> Vec<u64> {
    let mut seen = Vec::new();
    for _ in 0..1000 {
        let drained = c.drain(id, usize::MAX);
        assert_eq!(drained.error, None);
        let empty = drained.events.is_empty();
        seen.extend(drained.events.iter().map(|e| e.sequence));
        if empty && !drained.more && !c.kick_owed() && !c.check(id).unwrap() {
            return seen;
        }
    }
    panic!("the drain never settled");
}

#[test]
fn a_record_too_big_for_the_ring_is_never_written() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Latest);
    c.transport.publish(
        id.0,
        "a/big",
        &vec![1u8; eventring::DEFAULT_CAPACITY as usize],
    );
    let drained = c.drain(id, 5);
    assert_eq!((drained.events.len(), drained.error), (0, None));
}

#[test]
fn a_corrupt_ring_ends_the_drain_with_a_protocol_error() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Buffered);
    c.transport.publish(id.0, "a/1", b"x");
    c.transport.scribble_head(id.0);
    let drained = c.drain(id, 5);
    assert_eq!(drained.error, Some(-71));
}

#[test]
fn stats_reports_the_brokers_counters() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Buffered);
    c.transport.flood(id.0, 4);
    c.drain(id, 1);
    let stats = c.stats(id).unwrap();
    assert_eq!(
        (stats.qos, stats.depth, stats.queued, stats.delivered),
        (topics::QOS_BUFFERED, 8, 0, 4)
    );
    assert_eq!((stats.matched, stats.drops), (9, 3));
}

#[test]
fn raw_event_payload_can_be_unwrapped() {
    let wrapped = libmessenger::envelope::wrap(b"hello").unwrap();
    let event = super::RawEvent {
        topic: "t".into(),
        publisher: 1,
        sequence: 1,
        retained: false,
        payload: wrapped,
    };
    assert_eq!(event.unwrapped_payload(), b"hello");
}
