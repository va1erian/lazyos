//! The small pieces around a subscription's ring: its size, the `Kick` a
//! reader sends when it drained a stalled ring, and how a record or a read
//! error reaches the caller.

use eventring::{Kick, ReadError, Record, DEFAULT_CAPACITY, FLAG_RETAINED};
use lazyos_sys::errno::EAGAIN;

use super::{wire, Errno, RawEvent, SubId, Transport, EPIPE, EPROTO};

/// The bytes of one ring of the default capacity.
pub(super) const fn ring_bytes() -> usize {
    eventring::ring_bytes(DEFAULT_CAPACITY)
}

/// Send `id`'s kick; a full broker queue is [`Kick::Busy`] (sent again on
/// the next drain).
pub(super) fn kick<T: Transport>(transport: &mut T, id: SubId) -> Result<Kick, Errno> {
    let encoded = wire::kick_request(id).and_then(|request| wire::encode(&request))?;
    match transport.send(&encoded) {
        Ok(()) => Ok(Kick::Sent),
        Err(code) if code == -EAGAIN => Ok(Kick::Busy),
        Err(code) => Err(code),
    }
}

pub(super) fn read_errno(error: ReadError<Errno>) -> Errno {
    match error {
        ReadError::Corrupt => -EPROTO,
        ReadError::Gone => -EPIPE,
        ReadError::Kick(code) => code,
    }
}

impl From<&Record<'_>> for RawEvent {
    fn from(record: &Record<'_>) -> RawEvent {
        RawEvent {
            topic: record.topic.into(),
            publisher: record.publisher,
            sequence: record.sequence,
            retained: record.flags & FLAG_RETAINED != 0,
            payload: record.payload.to_vec(),
        }
    }
}
