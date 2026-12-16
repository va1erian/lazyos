//! The subscriber's read loop, in one place for every runtime (native
//! services, xui, Rhai): pop until empty, then arm and look once more, then
//! ask the broker for what a stalled ring had no room for, and report a
//! broker that went away once its last record is read.
//!
//! The runtime brings the two things that need the kernel: the `Kick` call
//! (a closure) and the notification's hang-up bit ([`Reader::hang_up`]).

use crate::{Consumer, Error, Record, Settled};

/// How a `Kick` call went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kick {
    /// The broker has it.
    Sent,
    /// The broker's queue was full: send it again at the next read.
    Busy,
}

/// Why [`Reader::next`] gave no record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError<E> {
    /// The broker wrote something impossible; the ring is unusable.
    Corrupt,
    /// The broker went away and every record it wrote has been read.
    Gone,
    /// The `Kick` call failed for good.
    Kick(E),
}

/// A consumer with the read protocol around it.
pub struct Reader {
    consumer: Consumer,
    gone: bool,
    kick_owed: bool,
}

impl Reader {
    /// Wrap `consumer`, armed at once: the first record written (a retained
    /// replay among them) signals, so the owner may park before it read.
    pub fn new(mut consumer: Consumer) -> Reader {
        consumer.arm();
        Reader {
            consumer,
            gone: false,
            kick_owed: false,
        }
    }

    /// The notification reported its peer gone: the broker will write no
    /// more, so an empty ring is the end.
    pub fn hang_up(&mut self) {
        self.gone = true;
    }

    /// Whether a busy broker refused the last `Kick`: read again soon,
    /// without waiting for a signal.
    pub fn kick_owed(&self) -> bool {
        self.kick_owed
    }

    /// The next record, or `None` when the ring is empty (armed for a
    /// signal, and `kick` called when the broker holds more).
    pub fn next<E>(
        &mut self,
        kick: impl FnOnce() -> Result<Kick, E>,
    ) -> Result<Option<Record<'_>>, ReadError<E>> {
        loop {
            // A check, then an unconditional pop: returning the borrowed
            // record from inside a conditional is what the borrow checker
            // cannot follow across loop iterations.
            if self.consumer.pending().map_err(corrupt)? > 0 {
                return self.consumer.pop().map_err(corrupt);
            }
            match self.consumer.settle().map_err(corrupt)? {
                Settled::More => continue,
                Settled::Idle { .. } if self.gone => return Err(ReadError::Gone),
                Settled::Idle { kick: stalled } => {
                    if stalled || self.kick_owed {
                        self.kick_owed = kick().map_err(ReadError::Kick)? == Kick::Busy;
                    }
                    return Ok(None);
                }
            }
        }
    }
}

fn corrupt<E>(_: Error) -> ReadError<E> {
    ReadError::Corrupt
}
