//! One subscription's delivery path as the broker owns it: the subscriber's
//! event ring, mapped here, and the signal end of its notification
//! (`topicsbroker::Sink`). Dropping it unmaps the ring and closes the
//! notification, so a removed subscription leaves nothing behind.

use eventring::{PushError, Record, Ring, FLAG_RETAINED};
use topicsbroker::{Event, Push, Sink};
use user::messenger::errno;
use user::sys;

/// A subscriber's ring and notification.
pub(super) struct RingSink {
    producer: eventring::Producer,
    buffer: u64,
    notify: u64,
}

impl RingSink {
    /// Map the `events` buffer a `Subscribe` carried and attach to the ring
    /// the subscriber laid in it. Takes ownership of both handles: on a
    /// refusal they are closed here and the code (`EINVAL`) is returned.
    pub(super) fn attach(events: libmessenger::Buffer, notify: u64) -> Result<RingSink, i64> {
        // The end must be one the broker can signal: a wait end (or anything
        // else) would fail every signal with a code that is not `EPIPE`, and
        // the subscription could never be reaped once its owner died.
        let signalable = lazyos_sys::msg::notify_signal(notify, 0).is_ok();
        match Self::map(events).and_then(|producer| {
            if signalable {
                Ok(producer)
            } else {
                Err(errno::EINVAL)
            }
        }) {
            Ok(producer) => Ok(RingSink {
                producer,
                buffer: events.handle,
                notify,
            }),
            Err(code) => {
                let _ = sys::buffer_close(events.handle);
                let _ = lazyos_sys::msg::close_handle(notify);
                Err(code)
            }
        }
    }

    fn map(events: libmessenger::Buffer) -> Result<eventring::Producer, i64> {
        let (address, size) = sys::buffer_map(events.handle).map_err(|_| errno::EINVAL)?;
        // The ring is the whole buffer from its start: a range is the
        // subscriber's word, checked against what the kernel says it holds.
        if events.offset != 0 || !events.fits(size) {
            return Err(errno::EINVAL);
        }
        let len = usize::try_from(events.len).map_err(|_| errno::EINVAL)?;
        // SAFETY: the kernel mapped `size >= len` bytes at `address`, and they
        // stay mapped until `Drop` closes the handle, after the producer is
        // last used. The subscriber may write them at any time; `eventring`
        // only touches them through atomics and raw copies and trusts
        // nothing it reads.
        let ring = unsafe { Ring::attach(address as *mut u8, len) };
        ring.map(|ring| ring.producer()).map_err(|_| errno::EINVAL)
    }
}

impl Sink for RingSink {
    fn push(&mut self, event: &Event) -> Push {
        let record = Record {
            sequence: event.sequence,
            publisher: event.publisher,
            flags: if event.retained { FLAG_RETAINED } else { 0 },
            topic: &event.topic,
            payload: &event.payload,
        };
        match self.producer.push(&record) {
            Ok(()) => Push::Placed,
            Err(PushError::Full) => Push::Full,
            Err(PushError::TooLong) => Push::TooLong,
            Err(PushError::Corrupt) => Push::Dead,
        }
    }

    fn is_empty(&mut self) -> Option<bool> {
        self.producer.is_empty().ok()
    }

    fn take_armed(&mut self) -> bool {
        self.producer.take_armed()
    }

    fn stall(&mut self) -> bool {
        self.producer.stall()
    }

    /// Any failure is a dead subscriber: `EPIPE` (its wait end is gone) is
    /// the usual one, and attach checked the end could be signalled at all.
    fn signal(&mut self) -> bool {
        lazyos_sys::msg::notify_signal(self.notify, 1).is_ok()
    }

    fn alive(&mut self) -> bool {
        lazyos_sys::msg::notify_signal(self.notify, 0).is_ok()
    }
}

impl Drop for RingSink {
    fn drop(&mut self) {
        let _ = sys::buffer_close(self.buffer);
        let _ = lazyos_sys::msg::close_handle(self.notify);
    }
}
