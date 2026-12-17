//! A scripted broker for the host tests: it answers the real wire protocol
//! (decoding requests with the generated stubs) behind [`Transport`] and
//! writes events into the client's rings with the real `eventring`
//! producer, over heap memory standing in for the shared buffer.

use libmessenger::client::Deadline;
use std::collections::{BTreeMap, VecDeque};

use eventring::{Producer, PushError, Record, Ring, FLAG_RETAINED};
use libmessenger::{Encoder, Header, Parcel};
use messenger_generated::errors::ERROR_FIELD;
use messenger_generated::os_lazy_messenger_topics_v1 as topics;

use super::{Errno, Transport, PEER_GONE};

/// One event the broker holds before it fits in the ring.
#[derive(Clone, Debug)]
pub(super) struct Held {
    pub topic: String,
    pub sequence: u64,
    pub retained: bool,
    pub payload: Vec<u8>,
}

pub(super) struct FakeSub {
    pub qos: u32,
    pub depth: u32,
    /// What the broker holds for a full ring, oldest first.
    pub queue: VecDeque<Held>,
    producer: Producer,
    /// The ring's buffer handle.
    buffer: u64,
    /// The client's end of the notification.
    pub notify: u64,
    pub delivered: u64,
}

#[derive(Default)]
pub(super) struct Fake {
    pub subs: BTreeMap<u64, FakeSub>,
    next_id: u64,
    next_handle: u64,
    next_sequence: u64,
    /// Ring memory by buffer handle. Never freed: the broker keeps its own
    /// mapping of a ring the client released, and writing to freed memory
    /// would be undefined behaviour, not a test failure.
    memory: BTreeMap<u64, Vec<u64>>,
    /// Notification words by the client's (wait) end.
    pub words: BTreeMap<u64, u64>,
    /// Signal end -> wait end.
    pub signals: BTreeMap<u64, u64>,
    pub closed: Vec<u64>,
    pub unmapped: Vec<u64>,
    /// `(method, error code)` answered once with an error field instead.
    pub fail: VecDeque<(u32, u32)>,
    /// Transport failures (`call` returns this errno) for one method, once.
    pub transport_fail: VecDeque<(u32, Errno)>,
    /// Every call answers with these raw bytes instead of a real reply.
    pub garbage: Option<Vec<u8>>,
    /// Every call seen: method and wait.
    pub log: Vec<(u32, Deadline)>,
    /// Requests seen, as bytes, for golden checks.
    pub requests: Vec<Vec<u8>>,
    /// Kicks received.
    pub kicks: usize,
    /// Kicks to refuse as `EAGAIN` (a full broker queue) before one lands.
    pub kicks_refused: usize,
    pub map_fail: Option<Errno>,
}

impl Fake {
    pub fn new() -> Fake {
        Fake {
            next_id: 1,
            next_handle: 100,
            next_sequence: 1,
            ..Fake::default()
        }
    }

    /// Make the next `Subscribe` hand out `id` again (a confused broker).
    pub fn next_id_for_test(&mut self, id: u64) {
        self.next_id = id;
    }

    fn handle(&mut self) -> u64 {
        self.next_handle += 1;
        self.next_handle
    }

    /// Publish `payload` on `topic` to subscription `id` (no filter matching
    /// is under test) under its QoS, and write what fits.
    pub fn publish(&mut self, id: u64, topic: &str, payload: &[u8]) {
        let held = self.held(topic, false, payload);
        let Some(sub) = self.subs.get_mut(&id) else {
            return;
        };
        let depth = if sub.qos == topics::QOS_LATEST {
            1
        } else {
            sub.depth as usize
        };
        while sub.queue.len() >= depth.max(1) {
            sub.queue.pop_front();
        }
        sub.queue.push_back(held);
        self.fill(id);
    }

    /// Hold `count` events at once, past the depth limit (a deep broker
    /// queue for the cap tests), and write what fits.
    pub fn flood(&mut self, id: u64, count: usize) {
        for n in 0..count {
            let held = self.held(&format!("t/{n}"), n % 2 == 0, &[n as u8; 3]);
            if let Some(sub) = self.subs.get_mut(&id) {
                sub.queue.push_back(held);
            }
        }
        self.fill(id);
    }

    /// The broker exits: the kernel marks every notification it held.
    pub fn exit(&mut self) {
        for sub in self.subs.values() {
            if let Some(word) = self.words.get_mut(&sub.notify) {
                *word |= PEER_GONE;
            }
        }
    }

    /// Write garbage into the head word of `id`'s ring, as a hostile
    /// broker could.
    pub fn scribble_head(&mut self, id: u64) {
        let buffer = self.subs[&id].buffer;
        let words = self.memory.get_mut(&buffer).unwrap();
        let base = words.as_mut_ptr() as *mut u8;
        // SAFETY: the head word lies inside the ring header, inside `words`.
        unsafe { base.add(eventring::off::HEAD + 2).write_volatile(0x10) }
    }

    fn held(&mut self, topic: &str, retained: bool, payload: &[u8]) -> Held {
        let sequence = self.next_sequence;
        self.next_sequence += 1;
        Held {
            topic: topic.into(),
            sequence,
            retained,
            payload: payload.to_vec(),
        }
    }

    /// Write what `id` holds into its ring, as the broker's turn does, and
    /// signal an armed ring.
    pub fn fill(&mut self, id: u64) {
        let Some(sub) = self.subs.get_mut(&id) else {
            return;
        };
        while let Some(held) = sub.queue.front() {
            let record = Record {
                sequence: held.sequence,
                publisher: 7,
                flags: if held.retained { FLAG_RETAINED } else { 0 },
                topic: &held.topic,
                payload: &held.payload,
            };
            match sub.producer.push(&record) {
                Ok(()) => {
                    sub.queue.pop_front();
                    sub.delivered += 1;
                }
                Err(PushError::Full) => {
                    sub.producer.stall();
                    break;
                }
                Err(_) => {
                    sub.queue.pop_front();
                }
            }
        }
        if sub.producer.take_armed() {
            if let Some(word) = self.words.get_mut(&sub.notify) {
                *word |= 1;
            }
        }
    }

    fn reply(method: u32, body: Vec<u8>) -> Vec<u8> {
        let parcel = Parcel {
            header: Header {
                version: libmessenger::VERSION,
                flags: 0,
                interface_id: topics::INTERFACE_ID,
                method,
                txn_id: 0,
                reply_to: 0,
                deadline_ns: 0,
            },
            body,
            objects: Vec::new(),
        };
        let mut out = Vec::new();
        parcel.encode(&mut out).expect("fake reply encodes");
        out
    }

    fn error(method: u32, code: u32) -> Vec<u8> {
        let mut body = Encoder::new();
        body.error(ERROR_FIELD, code, "fake").unwrap();
        Self::reply(method, body.finish())
    }

    fn serve(&mut self, request: &Parcel) -> Result<Vec<u8>, Errno> {
        let method = request.header.method;
        if let Some(garbage) = self.garbage.clone() {
            return Ok(garbage);
        }
        if let Some(position) = self.transport_fail.iter().position(|(m, _)| *m == method) {
            let (_, code) = self.transport_fail.remove(position).unwrap();
            return Err(code);
        }
        if let Some(position) = self.fail.iter().position(|(m, _)| *m == method) {
            let (_, code) = self.fail.remove(position).unwrap();
            return Ok(Self::error(method, code));
        }
        match method {
            topics::METHOD_SUBSCRIBE => self.subscribe(request),
            topics::METHOD_UNSUBSCRIBE => {
                let args = topics::decode_unsubscribe_args(&request.body).map_err(|_| -22)?;
                match self.subs.remove(&args.subscription) {
                    Some(_) => Ok(Self::reply(method, Vec::new())),
                    None => Ok(Self::error(method, 2)),
                }
            }
            topics::METHOD_STATS => {
                let args = topics::decode_unsubscribe_args(&request.body).map_err(|_| -22)?;
                let Some(sub) = self.subs.get(&args.subscription) else {
                    return Ok(Self::error(method, 2));
                };
                let stats = topics::Stats {
                    qos: sub.qos,
                    depth: sub.depth,
                    queued: sub.queue.len() as u64,
                    delivered: sub.delivered,
                    matched: 9,
                    drops: 3,
                };
                let body = topics::encode_stats_reply(&topics::StatsReply { stats });
                Ok(Self::reply(method, body.unwrap()))
            }
            _ => Ok(Self::error(method, 22)),
        }
    }

    /// `Subscribe`: attach to the client's ring through the buffer it sent
    /// and keep the notification's signal end.
    fn subscribe(&mut self, request: &Parcel) -> Result<Vec<u8>, Errno> {
        let method = topics::METHOD_SUBSCRIBE;
        let args =
            topics::decode_subscribe_args(&request.body, &request.objects).map_err(|_| -22)?;
        let Some(words) = self.memory.get_mut(&args.events.handle) else {
            return Ok(Self::error(method, 22));
        };
        let Some(&notify) = self.signals.get(&args.notify) else {
            return Ok(Self::error(method, 22));
        };
        let len = (args.events.len as usize).min(words.len() * 8);
        // SAFETY: `words` is never freed or resized while the fake lives
        // (see `memory`), and the ring touches it only through its atomics
        // and copies.
        let ring = unsafe { Ring::attach(words.as_mut_ptr() as *mut u8, len) };
        let Ok(ring) = ring else {
            return Ok(Self::error(method, 22));
        };
        let id = self.next_id;
        self.next_id += 1;
        self.subs.insert(
            id,
            FakeSub {
                qos: args.qos,
                depth: args.depth,
                queue: VecDeque::new(),
                producer: ring.producer(),
                buffer: args.events.handle,
                notify,
                delivered: 0,
            },
        );
        let body = topics::encode_subscribe_reply(&topics::SubscribeReply { subscription: id });
        Ok(Self::reply(method, body.unwrap()))
    }
}

impl Transport for Fake {
    fn call(&mut self, request: &[u8], reply: &mut [u8], wait: Deadline) -> Result<usize, Errno> {
        self.requests.push(request.to_vec());
        let parcel = Parcel::decode(request).expect("the client sends well-formed parcels");
        self.log.push((parcel.header.method, wait));
        let bytes = self.serve(&parcel)?;
        let length = bytes.len().min(reply.len());
        reply[..length].copy_from_slice(&bytes[..length]);
        Ok(bytes.len())
    }

    fn send(&mut self, request: &[u8]) -> Result<(), Errno> {
        self.requests.push(request.to_vec());
        let parcel = Parcel::decode(request).expect("the client sends well-formed parcels");
        assert_eq!(
            parcel.header.method,
            topics::METHOD_KICK,
            "only kicks go one way"
        );
        if self.kicks_refused > 0 {
            self.kicks_refused -= 1;
            return Err(-11);
        }
        self.kicks += 1;
        let args = topics::decode_kick_args(&parcel.body).map_err(|_| -22)?;
        self.fill(args.subscription);
        Ok(())
    }

    fn map(&mut self, bytes: usize) -> Result<(u64, *mut u8, usize), Errno> {
        if let Some(code) = self.map_fail {
            return Err(code);
        }
        let handle = self.handle();
        let words = self.memory.entry(handle).or_insert(vec![0u64; bytes / 8]);
        Ok((handle, words.as_mut_ptr() as *mut u8, bytes))
    }

    fn unmap(&mut self, buffer: u64) {
        self.unmapped.push(buffer);
    }

    fn notify_pair(&mut self) -> Result<(u64, u64), Errno> {
        let wait = self.handle();
        let signal = self.handle();
        self.words.insert(wait, 0);
        self.signals.insert(signal, wait);
        Ok((wait, signal))
    }

    fn take(&mut self, notify: u64) -> Result<u64, Errno> {
        self.words.get_mut(&notify).map(std::mem::take).ok_or(-9)
    }

    fn close(&mut self, handle: u64) {
        self.closed.push(handle);
        self.words.remove(&handle);
    }
}

/// A fake several owners can see, for tests that outlive the `Subscriber`.
#[derive(Clone)]
pub(super) struct Shared(pub std::rc::Rc<std::cell::RefCell<Fake>>);

impl Transport for Shared {
    fn call(&mut self, request: &[u8], reply: &mut [u8], wait: Deadline) -> Result<usize, Errno> {
        self.0.borrow_mut().call(request, reply, wait)
    }

    fn send(&mut self, request: &[u8]) -> Result<(), Errno> {
        self.0.borrow_mut().send(request)
    }

    fn map(&mut self, bytes: usize) -> Result<(u64, *mut u8, usize), Errno> {
        self.0.borrow_mut().map(bytes)
    }

    fn unmap(&mut self, buffer: u64) {
        self.0.borrow_mut().unmap(buffer)
    }

    fn notify_pair(&mut self) -> Result<(u64, u64), Errno> {
        self.0.borrow_mut().notify_pair()
    }

    fn take(&mut self, notify: u64) -> Result<u64, Errno> {
        self.0.borrow_mut().take(notify)
    }

    fn close(&mut self, handle: u64) {
        self.0.borrow_mut().close(handle)
    }
}
