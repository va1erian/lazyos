//! Request building and reply decoding for the topics broker, on the
//! `midlc`-generated stubs. Everything here is pure: bytes in, values out, so
//! the client logic and its fuzz tests need no kernel.

use libmessenger::{flags, Header, Parcel, VERSION};
use messenger_generated::errors::ERROR_FIELD;
use messenger_generated::os_lazy_messenger_topics_v1 as wire;

use super::super::error::EPROTO;
use super::{Errno, Qos, SubId, SubStats, EINVAL};

/// Encode a request parcel; a parcel the codec refuses is `-EINVAL`.
pub(super) fn encode(parcel: &Parcel) -> Result<Vec<u8>, Errno> {
    let mut bytes = Vec::new();
    parcel.encode(&mut bytes).map_err(|_| -EINVAL)?;
    Ok(bytes)
}

/// A header for a call on the topics interface. `ALLOW_NESTED` is required:
/// every client shares the broker's channel, so a call may overlap another
/// task's.
fn header(method: u32) -> Header {
    Header {
        version: VERSION,
        flags: flags::SYNC | flags::ALLOW_NESTED,
        interface_id: wire::INTERFACE_ID,
        method,
        txn_id: 0,
        reply_to: 0,
        deadline_ns: 0,
    }
}

fn request(method: u32, body: Vec<u8>, objects: Vec<libmessenger::Object>) -> Parcel {
    Parcel {
        header: header(method),
        body,
        objects,
    }
}

/// `Subscribe`: `depth` is clamped to the broker's `1..=64`. It carries the
/// ring the broker writes into (`events`, shared) and the signal end of the
/// notification it wakes us with (`notify`, which the kernel moves out of
/// this task's table when the call is sent).
pub(super) fn subscribe_request(
    filter: &str,
    qos: Qos,
    depth: u32,
    events: libmessenger::Buffer,
    notify: u64,
) -> Result<Parcel, Errno> {
    let args = wire::SubscribeArgs {
        filter: filter.into(),
        qos: qos.code(),
        depth: depth.clamp(1, Qos::MAX_DEPTH),
        events,
        notify,
    };
    let (body, objects) = wire::encode_subscribe_args(&args).map_err(|_| -EINVAL)?;
    Ok(request(wire::METHOD_SUBSCRIBE, body, objects))
}

/// `Kick`, one way: the ring has room again for what the broker holds.
pub(super) fn kick_request(id: SubId) -> Result<Parcel, Errno> {
    let body =
        wire::encode_kick_args(&wire::KickArgs { subscription: id.0 }).map_err(|_| -EINVAL)?;
    let mut parcel = request(wire::METHOD_KICK, body, Vec::new());
    parcel.header.flags = flags::ONE_WAY;
    Ok(parcel)
}

/// `Unsubscribe` or `Stats` (`method`): both take only the subscription id,
/// with one layout.
pub(super) fn by_id_request(method: u32, id: SubId) -> Result<Parcel, Errno> {
    let args = wire::UnsubscribeArgs { subscription: id.0 };
    let body = wire::encode_unsubscribe_args(&args).map_err(|_| -EINVAL)?;
    Ok(request(method, body, Vec::new()))
}

/// The negative errno of a structured error field in a reply, if it has one.
/// A code of zero is still a failure, reported as `-EPROTO` (a malformed
/// answer, not a refusal).
fn reply_error(parcel: &Parcel) -> Option<Errno> {
    let mut decoder = libmessenger::Decoder::new(&parcel.body);
    while let Ok(Some(field)) = decoder.next() {
        if field.kind == libmessenger::Kind::Error && field.id == ERROR_FIELD {
            return Some(match field.error_parts() {
                Ok((code, _)) if code != 0 => -i64::from(code),
                _ => -EPROTO,
            });
        }
    }
    None
}

/// Decode reply bytes and turn a broker error field into `Err`.
pub(super) fn parse_reply(bytes: &[u8]) -> Result<Parcel, Errno> {
    let parcel = Parcel::decode(bytes).map_err(|_| -EPROTO)?;
    match reply_error(&parcel) {
        Some(code) => Err(code),
        None => Ok(parcel),
    }
}

/// The new subscription id of a `Subscribe` reply. Ids start at 1, so zero
/// is the absent-field default of a malformed reply.
pub(super) fn decode_subscription(parcel: &Parcel) -> Result<SubId, Errno> {
    let reply = wire::decode_subscribe_reply(&parcel.body).map_err(|_| -EPROTO)?;
    match reply.subscription {
        0 => Err(-EPROTO),
        id => Ok(SubId(id)),
    }
}

/// A `Stats` reply.
pub(super) fn decode_stats(parcel: &Parcel) -> Result<SubStats, Errno> {
    let stats = wire::decode_stats_reply(&parcel.body)
        .map_err(|_| -EPROTO)?
        .stats;
    Ok(SubStats {
        qos: stats.qos,
        depth: stats.depth,
        queued: stats.queued,
        delivered: stats.delivered,
        matched: stats.matched,
        drops: stats.drops,
    })
}
