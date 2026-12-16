//! Topic-conformance self-test cases and payload codec helpers.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use libmessenger::client::Deadline;
use libmessenger::{Decoder, Encoder, Kind};
use user::central::{Bus, Event};
use user::messenger::{self, topics_client};

/// Friendly text for a Messenger API error.
pub(crate) fn err_text(error: messenger::Error) -> String {
    String::from(error.message())
}

/// Friendly text for a parcel codec error.
fn parcel_err_text(error: libmessenger::Error) -> String {
    String::from(error.message())
}

/// A tiny payload for the self-test: one string field.
pub(crate) fn test_payload(text: &str) -> Result<Vec<u8>, String> {
    let mut body = Encoder::new();
    body.string(1, text).map_err(parcel_err_text)?;
    Ok(body.finish())
}

/// The first string field of an event payload.
fn payload_text(event: &Event) -> Result<String, String> {
    let mut decoder = Decoder::new(&event.payload);
    while let Some(field) = decoder.next().map_err(parcel_err_text)? {
        if field.kind == Kind::String {
            return Ok(String::from(field.as_str().map_err(parcel_err_text)?));
        }
    }
    Err(String::from("payload has no string field"))
}

/// Fill every ring subscribed to `topic` exactly: two raw events of half a
/// ring each. What is published next waits at the broker, where the QoS
/// rules under test apply.
fn fill_rings(bus: &mut Bus, topic: &str) -> Result<(), String> {
    let half = eventring::DEFAULT_CAPACITY as usize / 2;
    let filler = alloc::vec![0xf1_u8; half - eventring::RECORD_HEADER - topic.len()];
    for _ in 0..2 {
        bus.client()
            .publish(topic, &filler, false)
            .map_err(|error| String::from(error.message()))?;
    }
    Ok(())
}

/// Read the two events [`fill_rings`] wrote.
fn skip_fillers(subscription: &mut user::central::Subscription) -> Result<(), String> {
    for _ in 0..2 {
        let event = subscription
            .recv(Deadline::Never)
            .map_err(err_text)?
            .ok_or("ring filler missing")?;
        if event.payload.first() != Some(&0xf1) {
            return Err(String::from("ring filler out of order"));
        }
    }
    Ok(())
}

/// Two subscriptions on one topic both receive the same event.
pub(crate) fn selftest_fanout(bus: &mut Bus) -> Result<(), String> {
    let mut first = bus
        .subscribe_with_qos("topics/fanout", topics_client::Qos::Latest)
        .map_err(err_text)?;
    let mut second = bus
        .subscribe_with_qos("topics/fanout", topics_client::Qos::Buffered(4))
        .map_err(err_text)?;
    let payload = test_payload("fanout-1")?;
    let matched = bus
        .publish("topics/fanout", &payload, false)
        .map_err(err_text)?;
    if matched != 2 {
        return Err(format!("matched {matched}, expected 2"));
    }
    let a = first
        .recv(Deadline::Never)
        .map_err(err_text)?
        .ok_or("first subscriber got no event")?;
    let b = second
        .recv(Deadline::Never)
        .map_err(err_text)?
        .ok_or("second subscriber got no event")?;
    if payload_text(&a)? != "fanout-1" || payload_text(&b)? != "fanout-1" {
        return Err(String::from("fanout payloads differ"));
    }
    if a.seq != b.seq {
        return Err(String::from("fanout copies disagree on sequence"));
    }
    first.unsubscribe().map_err(err_text)?;
    second.unsubscribe().map_err(err_text)?;
    Ok(())
}

/// `+` matches exactly one segment, trailing `#` matches zero or more.
///
/// The checks run under a private `selftest/` root: the platform services
/// publish real topics under `system/` and the broker is shared, so a
/// `system/#` subscription would race their traffic (issue #169).
pub(crate) fn selftest_wildcard(bus: &mut Bus) -> Result<(), String> {
    let mut one = bus
        .subscribe_with_qos("selftest/+/up", topics_client::Qos::Latest)
        .map_err(err_text)?;
    let mut any = bus
        .subscribe_with_qos("selftest/#", topics_client::Qos::Buffered(8))
        .map_err(err_text)?;

    // Four segments: `selftest/+/up` must not match, `selftest/#` must.
    let deep = test_payload("network-up")?;
    let matched = bus
        .publish("selftest/events/network/up", &deep, false)
        .map_err(err_text)?;
    if matched != 1 {
        return Err(format!("deep publish matched {matched}, expected 1"));
    }
    // Three segments: both filters match.
    let shallow = test_payload("events-up")?;
    let matched = bus
        .publish("selftest/events/up", &shallow, false)
        .map_err(err_text)?;
    if matched != 2 {
        return Err(format!("shallow publish matched {matched}, expected 2"));
    }
    // One segment: only `selftest/#` matches; `#` stands for zero segments too.
    let root = test_payload("selftest-up")?;
    let matched = bus.publish("selftest", &root, false).map_err(err_text)?;
    if matched != 1 {
        return Err(format!("root publish matched {matched}, expected 1"));
    }

    let event = one
        .recv(Deadline::Never)
        .map_err(err_text)?
        .ok_or("`selftest/+/up` got no event")?;
    if event.topic != "selftest/events/up" || payload_text(&event)? != "events-up" {
        return Err(format!(
            "`selftest/+/up` received {} ({})",
            event.topic,
            payload_text(&event)?
        ));
    }
    if one.recv(Deadline::Poll).map_err(err_text)?.is_some() {
        return Err(String::from("`selftest/+/up` matched a second event"));
    }

    let topics = [
        "selftest/events/network/up",
        "selftest/events/up",
        "selftest",
    ];
    for expected in topics {
        let event = any
            .recv(Deadline::Never)
            .map_err(err_text)?
            .ok_or("`selftest/#` queue ran dry")?;
        if event.topic != expected {
            return Err(format!(
                "`selftest/#` got {} expected {expected}",
                event.topic
            ));
        }
    }
    one.unsubscribe().map_err(err_text)?;
    any.unsubscribe().map_err(err_text)?;
    Ok(())
}

/// A retained publish is replayed to a later subscriber.
pub(crate) fn selftest_retained(bus: &mut Bus) -> Result<(), String> {
    let payload = test_payload("netd-up")?;
    let matched = bus
        .publish("selftest/health/netd", &payload, true)
        .map_err(err_text)?;
    if matched != 0 {
        return Err(format!("retained publish matched {matched}, expected 0"));
    }
    let mut subscription = bus
        .subscribe_with_qos("selftest/health/netd", topics_client::Qos::Latest)
        .map_err(err_text)?;
    let event = subscription
        .recv(Deadline::Never)
        .map_err(err_text)?
        .ok_or("new subscriber got no retained value")?;
    if !event.retained {
        return Err(String::from("replayed event is not marked retained"));
    }
    if event.topic != "selftest/health/netd" || payload_text(&event)? != "netd-up" {
        return Err(String::from("retained value payload changed"));
    }
    subscription.unsubscribe().map_err(err_text)?;
    Ok(())
}

/// `buffered(1)` drops the oldest event waiting at the broker on overflow
/// and counts it.
pub(crate) fn selftest_drop(bus: &mut Bus) -> Result<(), String> {
    let mut subscription = bus
        .subscribe_with_qos("topics/drop", topics_client::Qos::Buffered(1))
        .map_err(err_text)?;
    fill_rings(bus, "topics/drop")?;
    for text in ["drop-1", "drop-2", "drop-3"] {
        let payload = test_payload(text)?;
        bus.publish("topics/drop", &payload, false)
            .map_err(err_text)?;
    }
    let stats = subscription.stats().map_err(err_text)?;
    if stats.drops != 2 {
        return Err(format!("drops {} expected 2", stats.drops));
    }
    if stats.queued != 1 {
        return Err(format!("queued {} expected 1", stats.queued));
    }
    skip_fillers(&mut subscription)?;
    let event = subscription
        .recv(Deadline::Never)
        .map_err(err_text)?
        .ok_or("dropping subscriber got no event")?;
    if payload_text(&event)? != "drop-3" {
        return Err(format!(
            "oldest was not dropped: got {}",
            payload_text(&event)?
        ));
    }
    subscription.unsubscribe().map_err(err_text)?;
    Ok(())
}

/// Behind a ring that holds an event, `latest` keeps only the newest one and
/// counts the one it replaced; behind a full ring `buffered` keeps every
/// event up to its depth, in order.
pub(crate) fn selftest_qos(bus: &mut Bus) -> Result<(), String> {
    let mut latest = bus
        .subscribe_with_qos("topics/qos/latest", topics_client::Qos::Latest)
        .map_err(err_text)?;
    let mut buffered = bus
        .subscribe_with_qos("topics/qos/buffered", topics_client::Qos::Buffered(2))
        .map_err(err_text)?;
    // `latest` writes only into an empty ring: one event is enough.
    bus.publish("topics/qos/latest", &test_payload("qos-0")?, false)
        .map_err(err_text)?;
    fill_rings(bus, "topics/qos/buffered")?;
    for text in ["qos-1", "qos-2"] {
        let payload = test_payload(text)?;
        for topic in ["topics/qos/latest", "topics/qos/buffered"] {
            bus.publish(topic, &payload, false).map_err(err_text)?;
        }
    }
    let stats = latest.stats().map_err(err_text)?;
    if stats.drops != 1 {
        return Err(format!("latest drops {} expected 1", stats.drops));
    }
    for want in ["qos-0", "qos-2"] {
        let event = latest
            .recv(Deadline::Never)
            .map_err(err_text)?
            .ok_or("latest queue empty")?;
        if payload_text(&event)? != want {
            return Err(format!("latest delivered the wrong event, wanted {want}"));
        }
    }
    skip_fillers(&mut buffered)?;
    for want in ["qos-1", "qos-2"] {
        let event = buffered
            .recv(Deadline::Never)
            .map_err(err_text)?
            .ok_or("buffered queue empty")?;
        if payload_text(&event)? != want {
            return Err(format!("buffered delivered out of order, wanted {want}"));
        }
    }
    latest.unsubscribe().map_err(err_text)?;
    buffered.unsubscribe().map_err(err_text)?;
    Ok(())
}

/// After `unsubscribe` later publishes no longer match.
pub(crate) fn selftest_unsubscribe(bus: &mut Bus) -> Result<(), String> {
    let subscription = bus
        .subscribe_with_qos("topics/unsub", topics_client::Qos::Latest)
        .map_err(err_text)?;
    subscription.unsubscribe().map_err(err_text)?;
    let payload = test_payload("gone")?;
    let matched = bus
        .publish("topics/unsub", &payload, false)
        .map_err(err_text)?;
    if matched != 0 {
        return Err(format!("unsubscribed publish matched {matched}"));
    }
    Ok(())
}
