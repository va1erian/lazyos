//! One event as the ring carries it: a fixed header, the topic, the payload.

use crate::ALIGN;

/// Bytes of the fixed record header.
pub const RECORD_HEADER: usize = 24;
/// The event is a retained value replayed to a new subscriber.
pub const FLAG_RETAINED: u16 = 1;

/// One event, borrowed: what the producer writes and what the consumer gets
/// back (borrowed from the consumer's private copy, never shared memory).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record<'a> {
    pub sequence: u64,
    /// The publishing task's slot, as the broker saw it.
    pub publisher: u64,
    pub flags: u16,
    pub topic: &'a str,
    pub payload: &'a [u8],
}

/// Bytes a record with these lengths takes before alignment, or `None` when
/// the topic is longer than a header can say or the sum overflows `u32`.
pub fn record_bytes(topic_len: usize, payload_len: usize) -> Option<u32> {
    if topic_len > u16::MAX as usize {
        return None;
    }
    let len = RECORD_HEADER
        .checked_add(topic_len)?
        .checked_add(payload_len)?;
    u32::try_from(len).ok()
}

/// `len` rounded up to [`ALIGN`]; `None` on overflow.
pub(crate) fn aligned(len: u32) -> Option<u32> {
    len.checked_add(ALIGN - 1).map(|value| value & !(ALIGN - 1))
}

impl Record<'_> {
    /// The fixed header for a record of `len` bytes.
    pub(crate) fn header(&self, len: u32) -> [u8; RECORD_HEADER] {
        let mut out = [0u8; RECORD_HEADER];
        out[0..4].copy_from_slice(&len.to_le_bytes());
        out[4..6].copy_from_slice(&self.flags.to_le_bytes());
        out[6..8].copy_from_slice(&(self.topic.len() as u16).to_le_bytes());
        out[8..16].copy_from_slice(&self.sequence.to_le_bytes());
        out[16..24].copy_from_slice(&self.publisher.to_le_bytes());
        out
    }
}

/// What a header claims, before the body is copied.
pub(crate) struct Claimed {
    pub len: u32,
}

/// Read the length a header claims and check it against the bytes the
/// producer says it wrote (`avail`); `None` for a length that cannot be
/// right.
pub(crate) fn claim(header: &[u8; RECORD_HEADER], avail: u32) -> Option<Claimed> {
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let topic_len = u16::from_le_bytes([header[6], header[7]]) as u32;
    let fits = len as usize >= RECORD_HEADER
        && topic_len <= len - RECORD_HEADER as u32
        && aligned(len).is_some_and(|whole| whole <= avail);
    fits.then_some(Claimed { len })
}

/// Where the topic of a [`claim`]ed record copy ends.
fn topic_end(bytes: &[u8]) -> usize {
    RECORD_HEADER + u16::from_le_bytes([bytes[6], bytes[7]]) as usize
}

/// Whether a [`claim`]ed record copy's topic is UTF-8, the one check
/// [`claim`] could not make.
pub(crate) fn topic_is_text(bytes: &[u8]) -> bool {
    core::str::from_utf8(&bytes[RECORD_HEADER..topic_end(bytes)]).is_ok()
}

/// Parse a whole record from the consumer's private copy, which [`claim`]
/// and [`topic_is_text`] passed.
pub(crate) fn parse(bytes: &[u8]) -> Record<'_> {
    let word = |at: usize| {
        let mut eight = [0u8; 8];
        eight.copy_from_slice(&bytes[at..at + 8]);
        u64::from_le_bytes(eight)
    };
    let flags = u16::from_le_bytes([bytes[4], bytes[5]]);
    let topic_end = topic_end(bytes);
    let topic = core::str::from_utf8(&bytes[RECORD_HEADER..topic_end]).unwrap_or("");
    Record {
        sequence: word(8),
        publisher: word(16),
        flags,
        topic,
        payload: &bytes[topic_end..],
    }
}
