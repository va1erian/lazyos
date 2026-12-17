//! The producing end of an event ring: the broker.

use core::sync::atomic::Ordering;

use crate::record::{aligned, record_bytes};
use crate::{Error, PushError, Record, Region, ALIGN};

pub struct Producer {
    region: Region,
    /// Our position, private: the header copy is only ever written, so a
    /// consumer scribbling on it changes nothing here.
    head: u32,
    poisoned: bool,
}

// SAFETY: the region is shared memory both processes map; a `Producer` is the
// only writer of the data area and of `head` on this side, and moving it to
// another thread moves that role with it.
unsafe impl Send for Producer {}

impl Producer {
    pub(crate) fn new(region: Region, head: u32) -> Producer {
        Producer {
            region,
            head,
            poisoned: false,
        }
    }

    /// Bytes written and not yet consumed, or `Corrupt` when the consumer's
    /// position is impossible. Reads the shared tail exactly once.
    pub fn used(&mut self) -> Result<u32, Error> {
        if self.poisoned {
            return Err(Error::Corrupt);
        }
        let tail = self.region.tail().load(Ordering::Acquire);
        let used = self.head.wrapping_sub(tail);
        if used > self.region.capacity() || !used.is_multiple_of(ALIGN) {
            self.poisoned = true;
            return Err(Error::Corrupt);
        }
        Ok(used)
    }

    /// Whether the consumer has read everything written.
    pub fn is_empty(&mut self) -> Result<bool, Error> {
        Ok(self.used()? == 0)
    }

    /// Write one record, whole or not at all.
    pub fn push(&mut self, record: &Record) -> Result<(), PushError> {
        let len =
            record_bytes(record.topic.len(), record.payload.len()).ok_or(PushError::TooLong)?;
        let whole = aligned(len).ok_or(PushError::TooLong)?;
        if whole > self.region.capacity() {
            return Err(PushError::TooLong);
        }
        let used = self.used().map_err(|_| PushError::Corrupt)?;
        if whole > self.region.capacity() - used {
            return Err(PushError::Full);
        }
        let header = record.header(len);
        let mut at = self.head;
        for piece in [&header[..], record.topic.as_bytes(), record.payload] {
            self.region.write(at, piece);
            at = at.wrapping_add(piece.len() as u32);
        }
        self.head = self.head.wrapping_add(whole);
        // SeqCst, not just Release: it pairs with the consumer's arm-then-look
        // (`Consumer::settle`) so that either the consumer sees this record or
        // `take_armed` sees its arm.
        self.region.head().store(self.head, Ordering::SeqCst);
        Ok(())
    }

    /// Whether the consumer asked for a wake since the last call, clearing
    /// the request: one wake per burst.
    pub fn take_armed(&mut self) -> bool {
        self.region.armed().swap(0, Ordering::SeqCst) != 0
    }

    /// Mark the ring stalled (events wait in the broker for room). `true`
    /// when this set the flag, which the broker answers with a signal
    /// whether or not the consumer armed: it may be idle on a ring it
    /// already drained.
    pub fn stall(&mut self) -> bool {
        self.region.stalled().swap(1, Ordering::SeqCst) == 0
    }

    /// Data bytes the ring holds.
    pub fn capacity(&self) -> u32 {
        self.region.capacity()
    }

    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }
}
