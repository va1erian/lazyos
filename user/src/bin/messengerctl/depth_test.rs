//! A hostile `Buffered` depth (audit #5): the Messenger client clamps the depth
//! it asks for, so this test subscribes unclamped with `depth = u32::MAX`, as
//! a malicious client would, and checks the broker still queues at most
//! `Qos::MAX_DEPTH` events. Events are full-size, so the subscription's
//! 16 KiB ring takes one and the rest wait at the broker.

use alloc::format;
use alloc::string::String;
use messenger_generated::os_lazy_messenger_topics_v1 as generated;
use user::central::Bus;
use user::messenger::topics_client;

use super::topic_tests::err_text;

const TOPIC: &str = generated::TOPIC_TOPICS_DEPTH;

/// Subscribe with an unclamped depth, publish past `MAX_DEPTH` (and the one
/// event the ring takes), and read the subscription's counters: the broker
/// holds `MAX_DEPTH` events and dropped the rest.
pub(crate) fn selftest_depth(bus: &mut Bus) -> Result<(), String> {
    let subscription = bus
        .subscribe_unclamped(TOPIC, generated::QOS_BUFFERED, u32::MAX)
        .map_err(err_text)?;
    let max = u64::from(topics_client::Qos::MAX_DEPTH);
    let extra = 8;
    let payload = alloc::vec![0x5a_u8; topics_client::MAX_PAYLOAD];
    for _ in 0..1 + max + extra {
        bus.client()
            .publish(TOPIC, &payload, false)
            .map_err(|error| String::from(error.message()))?;
    }
    let stats = subscription.stats().map_err(err_text)?;
    subscription.unsubscribe().map_err(err_text)?;
    if stats.delivered != 1 || stats.queued != max || stats.drops != extra {
        return Err(format!(
            "depth {} ring {} queued {} drops {}, expected 1, {max} queued and {extra} drops",
            stats.depth, stats.delivered, stats.queued, stats.drops
        ));
    }
    Ok(())
}
