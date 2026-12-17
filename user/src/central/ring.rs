//! A central-broker subscription delivered through its own event ring.
//!
//! At subscribe time this task creates a buffer, lays an event ring in it
//! (`libs/eventring`) and makes a notification; the request hands the broker
//! the buffer and the notification's signal end. From then on the broker
//! writes events into the ring and signals only when this side asked for a
//! wake, so reading an event is a copy out of memory, not a call:
//!
//! * **in a loop**: put [`Subscription::notify`] in the loop's wait set; when
//!   it is reported, call [`Subscription::ready`] (takes the notification's
//!   word), then [`Subscription::try_next`] until it says `None`;
//! * **one-shot**: [`Subscription::recv`] reads, and parks on a private wait
//!   set when the ring is empty.
//!
//! `try_next` finding the ring empty arms it and looks once more, so an event
//! written in between is never missed, and sends the one `Kick` a stalled
//! ring asks for (the broker holds events the ring had no room for).

use alloc::rc::Rc;

use eventring::{Kick, ReadError, Reader, Ring, DEFAULT_CAPACITY};
use lazyos_sys::msg::NOTIFY_PEER_GONE;
use libmessenger::client::Deadline;
use messenger_generated::topics;

use super::{unwrap_event, Event};
use crate::messenger::topics_client::{self, lift};
use crate::messenger::waitset::{Ready, WaitSet};
use crate::messenger::{errno, Error, Result};
use crate::sys;

/// A live central-broker subscription. Dropping it closes the ring and the
/// notification; the broker unsubscribes it at its next event.
pub struct Subscription {
    client: Rc<topics_client::Client>,
    id: u64,
    reader: Reader,
    /// Our handle of the ring's buffer (mapped where the consumer reads).
    buffer: u64,
    /// The notification's wait end.
    notify: u64,
    /// The private set [`Subscription::park`] waits on, made on first use.
    park: Option<WaitSet>,
    /// The loop's wait set (handle) and token this subscription is watched
    /// under, removed when it drops.
    watched: Option<(u64, u64)>,
    /// Ticks an [`topics::Events::next_event`] read may wait for an event.
    wait_ticks: u64,
}

impl Subscription {
    /// Lay a ring, make a notification and subscribe with both.
    pub(super) fn open(
        client: Rc<topics_client::Client>,
        filter: &str,
        qos: u32,
        depth: u32,
        within: Deadline,
    ) -> Result<Subscription> {
        let size = eventring::ring_bytes(DEFAULT_CAPACITY) as u64;
        let (buffer, address, mapped) = sys::buffer_create(size).map_err(Error::Errno)?;
        // SAFETY: the kernel mapped `mapped >= size` bytes at `address` for
        // this task; they stay mapped until `Drop` closes `buffer`, after
        // the consumer's last use. The broker writes them at any time;
        // `eventring` touches them only through atomics and raw copies.
        let ring = unsafe { Ring::create(address as *mut u8, size as usize, DEFAULT_CAPACITY) };
        let Ok(ring) = ring else {
            let _ = sys::buffer_close(buffer);
            return Err(Error::Errno(-errno::EINVAL));
        };
        // Armed from the start (`Reader::new`): the first write, a retained
        // replay among them, signals, so a loop may park before it read.
        let reader = Reader::new(ring.consumer());
        let (notify, signal) = match lazyos_sys::msg::notify_create() {
            Ok(ends) => ends,
            Err(code) => {
                let _ = sys::buffer_close(buffer);
                return Err(Error::Errno(code));
            }
        };
        let events = libmessenger::Buffer::whole(buffer, mapped.min(size));
        let subscribed = client.subscribe_within(filter, qos, depth, events, signal, within);
        let id = match subscribed {
            Ok(id) => id,
            Err(error) => {
                // The signal end moved with the request unless a refusal
                // before queueing kept it; close it only then (handle
                // numbers are reused, see `objects_kept`).
                let kept = matches!(&error, libmessenger::client::CallError::Transport(errno)
                    if lazyos_sys::msg::objects_kept(errno.to_syscall()));
                if kept {
                    let _ = lazyos_sys::msg::close_handle(signal);
                }
                let _ = lazyos_sys::msg::close_handle(notify);
                let _ = sys::buffer_close(buffer);
                return Err(lift(error));
            }
        };
        Ok(Subscription {
            client,
            id,
            reader,
            buffer,
            notify,
            park: None,
            watched: None,
            wait_ticks: 0,
        })
    }

    /// The broker-side subscription id.
    pub const fn id(&self) -> u64 {
        self.id
    }

    /// The notification's wait end.
    pub const fn notify(&self) -> u64 {
        self.notify
    }

    /// Watch this subscription in a loop's `set` under `token`; it leaves
    /// the set when it drops (an item whose source closed would report a
    /// hang-up at every wait). When the wait reports `token`, call
    /// [`Subscription::ready`], then read with [`Subscription::try_next`]
    /// until `None`.
    pub fn watch(&mut self, set: &mut WaitSet, token: u64) -> Result<()> {
        if let Some((handle, old)) = self.watched.take() {
            let _ = lazyos_sys::msg::waitset_remove(handle, old);
        }
        set.add_notify(self.notify, token)?;
        self.watched = Some((set.handle(), token));
        Ok(())
    }

    /// Whether [`Subscription::watch`] put it in a set.
    pub const fn watched(&self) -> bool {
        self.watched.is_some()
    }

    /// Take the notification's word after a wait reported it, so the level
    /// drops until the broker signals again. Call it before reading. A
    /// broker that went away leaves its hang-up bit, which no take clears:
    /// [`Subscription::try_next`] then fails once the ring is read out.
    pub fn ready(&mut self) {
        let word = lazyos_sys::msg::notify_take(self.notify).unwrap_or(NOTIFY_PEER_GONE);
        if word & NOTIFY_PEER_GONE != 0 {
            self.reader.hang_up();
        }
    }

    /// The next event in the ring, or `None` when it is empty (armed for a
    /// wake, and the broker kicked if it holds more). No call to the broker
    /// unless the ring had stalled. `EPIPE` once the broker is gone and the
    /// ring read out.
    pub fn try_next(&mut self) -> Result<Option<Event>> {
        let (client, id) = (&self.client, self.id);
        let kick = || match client.kick(id).map_err(lift) {
            Ok(()) => Ok(Kick::Sent),
            Err(error) if error.errno() == Some(-errno::EAGAIN) => Ok(Kick::Busy),
            Err(error) => Err(error),
        };
        match self.reader.next(kick) {
            Ok(record) => Ok(record.as_ref().map(unwrap_event)),
            Err(ReadError::Corrupt) => Err(Error::Errno(-errno::EIO)),
            Err(ReadError::Gone) => Err(Error::Errno(-errno::EPIPE)),
            Err(ReadError::Kick(error)) => Err(error),
        }
    }

    /// The tick a loop must read again without a wake: a busy broker
    /// refused the last kick. `None` when the notification will say when.
    pub fn retry_at(&self) -> Option<u64> {
        self.reader.kick_owed().then(|| sys::clock() + 1)
    }

    /// The next event, waiting `within` for one: `Ok(None)` when it passed
    /// first ([`Deadline::Poll`] only reads).
    pub fn recv(&mut self, within: Deadline) -> Result<Option<Event>> {
        let deadline = match within {
            Deadline::Poll => return self.try_next(),
            Deadline::Never => None,
            Deadline::Within(_) => Some(within.absolute_ticks(sys::clock())),
        };
        loop {
            if let Some(event) = self.try_next()? {
                return Ok(Some(event));
            }
            if !self.park(deadline)? {
                return Ok(None);
            }
        }
    }

    /// Park until the broker signals, or `deadline` (absolute ticks, `None`
    /// = for ever): `true` when it signalled, `false` at the deadline. Read
    /// with [`Subscription::try_next`] until `None` (which arms the ring)
    /// before parking, then read again.
    pub fn park(&mut self, deadline: Option<u64>) -> Result<bool> {
        if self.park.is_none() {
            let mut set = WaitSet::new()?;
            set.add_notify(self.notify, 0)?;
            self.park = Some(set);
        }
        let set = self.park.as_ref().ok_or(Error::Errno(-errno::EINVAL))?;
        let mut ready = [Ready::default(); 1];
        let deadline = match (deadline, self.retry_at()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if set.wait(&mut ready, deadline)? == 0 {
            return Ok(false);
        }
        self.ready();
        Ok(true)
    }

    /// Let each [`topics::Events::next_event`] wait up to `ticks` for an
    /// event (`0`: only read).
    pub fn set_wait_ticks(&mut self, ticks: u64) {
        self.wait_ticks = ticks;
    }

    /// Per-subscription delivery counters, including QoS overflow drops.
    pub fn stats(&self) -> Result<topics_client::SubscriptionStats> {
        self.client.stats(self.id).map_err(lift)
    }

    /// Drop this subscription; later publishes stop matching it.
    pub fn unsubscribe(self) -> Result<()> {
        self.client.unsubscribe(self.id).map_err(lift)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.park = None;
        if let Some((set, token)) = self.watched.take() {
            let _ = lazyos_sys::msg::waitset_remove(set, token);
        }
        let _ = lazyos_sys::msg::close_handle(self.notify);
        let _ = sys::buffer_close(self.buffer);
    }
}

/// The typed stream's read: the ring's next event, waiting
/// [`Subscription::set_wait_ticks`] for one.
impl topics::Events for Subscription {
    type Error = Error;

    fn next_event(&mut self) -> Result<Option<topics::RawEvent>> {
        let within = match self.wait_ticks {
            0 => Deadline::Poll,
            ticks => Deadline::ticks(ticks),
        };
        Ok(self.recv(within)?.map(|event| topics::RawEvent {
            topic: event.topic,
            retained: event.retained,
            publisher: event.publisher,
            payload: event.payload,
        }))
    }
}
