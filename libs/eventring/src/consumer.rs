//! The consuming end of an event ring: the subscriber.

use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use crate::record::{self, aligned, claim, RECORD_HEADER};
use crate::{Error, Record, Region, ALIGN};

/// What [`Consumer::settle`] found once the ring looked drained.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settled {
    /// Records arrived meanwhile: read again before sleeping.
    More,
    /// Empty and armed: sleep until the notification fires. `kick` says the
    /// broker holds events the ring had no room for; send it one `Kick`.
    Idle { kick: bool },
}

pub struct Consumer {
    region: Region,
    /// Our position, private (see `Producer::head`).
    tail: u32,
    poisoned: bool,
    /// The private copy of the record [`Consumer::pop`] last returned.
    copy: Vec<u8>,
}

// SAFETY: as for `Producer`: the consumer is the only writer of `tail` and
// `armed` on its side, and moving it moves that role.
unsafe impl Send for Consumer {}

impl Consumer {
    pub(crate) fn new(region: Region, tail: u32) -> Consumer {
        Consumer {
            region,
            tail,
            poisoned: false,
            copy: Vec::new(),
        }
    }

    /// Bytes the producer says are waiting, or `Corrupt` when its position
    /// is impossible. Reads the shared head exactly once.
    pub fn pending(&mut self) -> Result<u32, Error> {
        if self.poisoned {
            return Err(Error::Corrupt);
        }
        let head = self.region.head().load(Ordering::SeqCst);
        let avail = head.wrapping_sub(self.tail);
        if avail > self.region.capacity() || !avail.is_multiple_of(ALIGN) {
            return Err(self.poison());
        }
        Ok(avail)
    }

    /// The next event, copied into private memory before it is parsed, or
    /// `None` when the ring is empty. A record whose header cannot be right
    /// poisons the endpoint.
    pub fn pop(&mut self) -> Result<Option<Record<'_>>, Error> {
        let avail = self.pending()?;
        if avail == 0 {
            return Ok(None);
        }
        let mut header = [0u8; RECORD_HEADER];
        if avail < RECORD_HEADER as u32 {
            return Err(self.poison());
        }
        self.region.read(self.tail, &mut header);
        let Some(claimed) = claim(&header, avail) else {
            return Err(self.poison());
        };
        self.copy.clear();
        self.copy.resize(claimed.len as usize, 0);
        self.region.read(self.tail, &mut self.copy);
        // The header in the copy is the one checked only if the producer did
        // not rewrite it between the two reads: put the checked one back.
        self.copy[..RECORD_HEADER].copy_from_slice(&header);
        // `claim` checked the aligned length fits `avail`.
        let whole = aligned(claimed.len).unwrap_or(avail);
        self.tail = self.tail.wrapping_add(whole);
        self.region.tail().store(self.tail, Ordering::Release);
        if !record::topic_is_text(&self.copy) {
            return Err(self.poison());
        }
        Ok(Some(record::parse(&self.copy)))
    }

    /// Ask for a wake: set the `armed` flag. [`Consumer::settle`] does it
    /// in the order that cannot miss a record.
    pub fn arm(&mut self) {
        self.region.armed().store(1, Ordering::SeqCst);
    }

    /// The step after a drain: arm, then look once more. An empty ring is
    /// [`Settled::Idle`] (taking the stalled flag), a record that slipped in
    /// is [`Settled::More`]. Sleep only on `Idle`; a record published after
    /// the look sees the arm and signals.
    pub fn settle(&mut self) -> Result<Settled, Error> {
        self.arm();
        if self.pending()? > 0 {
            return Ok(Settled::More);
        }
        let kick = self.region.stalled().swap(0, Ordering::SeqCst) != 0;
        Ok(Settled::Idle { kick })
    }

    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    fn poison(&mut self) -> Error {
        self.poisoned = true;
        Error::Corrupt
    }
}
