//! A topic subscription on LazyOS: an event ring in this process's memory
//! that the broker writes into, and a notification it signals when the ring
//! was read empty (`docs/architecture/event-rings-and-wait-sets.md`).
//! Reading an event is a copy out of the ring; only a wait parks, on a
//! private wait set holding the notification.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use eventring::{Kick, ReadError, Reader, Ring, DEFAULT_CAPACITY};
use lazyos_sys::errno::{EAGAIN, EINVAL, EIO, EPIPE, ETIMEDOUT};
use lazyos_sys::msg::{self, parcel, Ready, Source, NOTIFY_PEER_GONE};
use lazyos_sys::time;
use libmessenger::{flags, Parcel};
use messenger_generated::os_lazy_messenger_topics_v1 as topics;

use super::bus::{BusError, TopicEvent, TopicStream, Wait};

/// Largest subscribe reply (a subscription id, or an error field).
const REPLY_BUFFER: usize = 1024;

/// The ring, its buffer and notification, and how to kick the broker.
struct RingStream {
    reader: Reader,
    buffer: u64,
    notify: u64,
    /// The private wait set holding `notify`, made on the first wait.
    set: Option<u64>,
    endpoint: u64,
    id: u64,
}

/// Lay a ring, make a notification and subscribe with both.
pub(super) fn subscribe(
    endpoint: u64,
    filter: &str,
    qos: u32,
    depth: u32,
) -> Result<(u64, Box<dyn TopicStream>), BusError> {
    let size = eventring::ring_bytes(DEFAULT_CAPACITY) as u64;
    let (buffer, address, mapped) = msg::buffer_create(size).map_err(BusError::errno)?;
    // SAFETY: the kernel mapped `mapped >= size` bytes at `address` for this
    // process; they stay mapped until `Drop` closes `buffer`, after the
    // reader's last use. `eventring` touches them only through atomics and
    // raw copies, since the broker writes them at any time.
    let ring = unsafe { Ring::create(address as *mut u8, size as usize, DEFAULT_CAPACITY) };
    let Ok(ring) = ring else {
        let _ = msg::buffer_close(buffer);
        return Err(BusError::errno(-EINVAL));
    };
    let reader = Reader::new(ring.consumer());
    let (notify, signal) = match msg::notify_create() {
        Ok(ends) => ends,
        Err(code) => {
            let _ = msg::buffer_close(buffer);
            return Err(BusError::errno(code));
        }
    };
    let mut stream = RingStream {
        reader,
        buffer,
        notify,
        set: None,
        endpoint,
        id: 0,
    };
    let events = libmessenger::Buffer::whole(buffer, mapped.min(size));
    match request(endpoint, filter, qos, depth, events, signal) {
        Ok(id) => {
            stream.id = id;
            Ok((id, Box::new(stream)))
        }
        // `request` closed the signal end if it stayed here; `stream`
        // closes the rest as it drops.
        Err(error) => Err(error),
    }
}

/// The `Subscribe` call; the subscription id. Owns `notify`, the signal
/// end: it moves to the broker with the request, or is closed here when a
/// refusal kept it ([`msg::objects_kept`]).
fn request(
    endpoint: u64,
    filter: &str,
    qos: u32,
    depth: u32,
    events: libmessenger::Buffer,
    notify: u64,
) -> Result<u64, BusError> {
    let args = topics::SubscribeArgs {
        filter: String::from(filter),
        qos,
        depth,
        events,
        notify,
    };
    let (body, objects) = match topics::encode_subscribe_args(&args) {
        Ok(parts) => parts,
        Err(error) => {
            let _ = msg::close_handle(notify);
            return Err(invalid(error));
        }
    };
    let mut request = parcel::request(
        topics::INTERFACE_ID,
        topics::METHOD_SUBSCRIBE,
        flags::SYNC | flags::ALLOW_NESTED,
        body,
    );
    request.objects = objects;
    let mut reply = alloc::vec![0u8; REPLY_BUFFER];
    let deadline = time::deadline_after_ms(SUBSCRIBE_MS);
    let reply = parcel::call(endpoint, &request, &mut reply, deadline).map_err(|code| {
        if msg::objects_kept(code) {
            let _ = msg::close_handle(notify);
        }
        BusError::errno(code)
    })?;
    if let Some(error) = refusal(&reply) {
        return Err(error);
    }
    let id = topics::decode_subscribe_reply(&reply.body)
        .map_err(invalid)?
        .subscription;
    (id != 0).then_some(id).ok_or_else(|| BusError::errno(-EIO))
}

/// What `Subscribe` may take (the IDL's own bound).
const SUBSCRIBE_MS: u64 = 500;

/// The broker's structured refusal in a reply, if it sent one, as the
/// negative errno every `BusError` carries.
fn refusal(reply: &Parcel) -> Option<BusError> {
    let (code, message) = super::codec::reply_error(&reply.body)?;
    Some(BusError {
        code: -i64::from(code),
        message,
    })
}

fn invalid(error: libmessenger::Error) -> BusError {
    BusError {
        code: -EINVAL,
        message: String::from(error.message()),
    }
}

impl RingStream {
    /// One read of the ring, kicking the broker when it holds more.
    fn read(&mut self) -> Result<Option<TopicEvent>, BusError> {
        let (endpoint, id) = (self.endpoint, self.id);
        let kick = || send_kick(endpoint, id);
        match self.reader.next(kick) {
            Ok(Some(record)) => Ok(Some(TopicEvent {
                topic: String::from(record.topic),
                retained: record.flags & eventring::FLAG_RETAINED != 0,
                sequence: record.sequence,
                publisher: record.publisher,
                payload: Vec::from(record.payload),
            })),
            Ok(None) => Ok(None),
            Err(ReadError::Corrupt) => Err(BusError::errno(-EIO)),
            Err(ReadError::Gone) => Err(BusError::errno(-EPIPE)),
            Err(ReadError::Kick(error)) => Err(error),
        }
    }

    /// Park until the broker signals or `deadline_ns` passes; `false` at the
    /// deadline. A kick a busy broker refused bounds the park to a tick.
    fn park(&mut self, deadline_ns: Option<u64>) -> Result<bool, BusError> {
        let set = match self.set {
            Some(set) => set,
            None => {
                let set = msg::waitset_create().map_err(BusError::errno)?;
                if let Err(code) = msg::waitset_add(set, Source::Notify(self.notify), 0, 0) {
                    let _ = msg::close_handle(set);
                    return Err(BusError::errno(code));
                }
                self.set = Some(set);
                set
            }
        };
        let bound = match self.reader.kick_owed() {
            true => {
                let soon = time::monotonic_ns().saturating_add(time::TICK_NS);
                Some(deadline_ns.map_or(soon, |at| at.min(soon)))
            }
            false => deadline_ns,
        };
        let mut ready = [Ready::default(); 1];
        match msg::waitset_wait(set, &mut ready, bound) {
            Ok(_) => {
                let word = msg::notify_take(self.notify).unwrap_or(NOTIFY_PEER_GONE);
                if word & NOTIFY_PEER_GONE != 0 {
                    self.reader.hang_up();
                }
                Ok(true)
            }
            // Only the tick a refused kick asked for passed: read again.
            Err(code) if code == -ETIMEDOUT => {
                Ok(self.reader.kick_owed()
                    && deadline_ns.is_none_or(|at| time::monotonic_ns() < at))
            }
            Err(code) => Err(BusError::errno(code)),
        }
    }
}

/// The one-way `Kick`; a full broker queue is [`Kick::Busy`].
fn send_kick(endpoint: u64, id: u64) -> Result<Kick, BusError> {
    let body = topics::encode_kick_args(&topics::KickArgs { subscription: id }).map_err(invalid)?;
    let request = parcel::request(
        topics::INTERFACE_ID,
        topics::METHOD_KICK,
        flags::ONE_WAY,
        body,
    );
    let mut bytes = Vec::new();
    request.encode(&mut bytes).map_err(invalid)?;
    match msg::send(endpoint, &bytes) {
        Ok(()) => Ok(Kick::Sent),
        Err(code) if code == -EAGAIN => Ok(Kick::Busy),
        Err(code) => Err(BusError::errno(code)),
    }
}

impl TopicStream for RingStream {
    fn next(&mut self, wait: Wait) -> Result<Option<TopicEvent>, BusError> {
        let deadline_ns = match wait {
            Wait::Poll => return self.read(),
            Wait::Forever => None,
            Wait::Ms(ms) => Some(time::monotonic_ns().saturating_add(ms.saturating_mul(1_000_000))),
        };
        loop {
            if let Some(event) = self.read()? {
                return Ok(Some(event));
            }
            if !self.park(deadline_ns)? {
                return Ok(None);
            }
        }
    }
}

impl Drop for RingStream {
    fn drop(&mut self) {
        if let Some(set) = self.set.take() {
            let _ = msg::close_handle(set);
        }
        let _ = msg::close_handle(self.notify);
        let _ = msg::buffer_close(self.buffer);
    }
}
