//! Byte-script fuzzing of the ring against a reference model.
//!
//! [`run`] reads its input as a script of operations on one ring: push an
//! event, pop, settle, stall, take the arm, scribble on shared memory as a
//! hostile peer would, or start a fresh ring at a random position. The seeded
//! tests run it; a crash replays from its seed.
//!
//! **Invariants.** While nothing has scribbled the ring ("clean") every result
//! must match the model exactly: same events in order, `Full` exactly when
//! the bytes do not fit, a wake exactly when armed. After a scribble the ring
//! is "tainted" and may deliver garbage, so only safety is checked: nothing
//! panics, a poisoned endpoint stays poisoned, a delivered event is no longer
//! than the ring, and the guard words around the region are never touched.

use std::collections::VecDeque;
use std::string::String;
use std::vec;
use std::vec::Vec;

use crate::record::aligned;
use crate::{
    off, record_bytes, ring_bytes, Consumer, Producer, PushError, Record, Ring, Settled,
    MIN_CAPACITY,
};

const GUARD: u64 = 0xA5A5_A5A5_A5A5_A5A5;
const GUARD_WORDS: usize = 512;

/// Ring memory between two guard areas that must stay untouched.
pub struct Mem {
    words: Vec<u64>,
    len: usize,
}

impl Mem {
    pub fn new(capacity: u32) -> Mem {
        let len = ring_bytes(capacity);
        let mut words = vec![0u64; GUARD_WORDS * 2 + len / 8];
        words[..GUARD_WORDS].fill(GUARD);
        let end = words.len() - GUARD_WORDS;
        words[end..].fill(GUARD);
        Mem { words, len }
    }

    pub fn base(&mut self) -> *mut u8 {
        self.words[GUARD_WORDS..].as_mut_ptr() as *mut u8
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn guards_intact(&self) -> bool {
        let end = self.words.len() - GUARD_WORDS;
        self.words[..GUARD_WORDS].iter().all(|w| *w == GUARD)
            && self.words[end..].iter().all(|w| *w == GUARD)
    }

    /// Write one byte at `offset` into the region, as a hostile peer would.
    pub fn scribble(&mut self, offset: usize, value: u8) {
        let base = self.base();
        // SAFETY: `offset < len`, inside the region.
        unsafe { base.add(offset % self.len).write_volatile(value) }
    }
}

/// One event in the model.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Model {
    sequence: u64,
    topic: String,
    payload: Vec<u8>,
}

struct Script<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Script<'_> {
    fn byte(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(byte)
    }

    fn word(&mut self) -> Option<u16> {
        Some(u16::from(self.byte()?) << 8 | u16::from(self.byte()?))
    }
}

struct State {
    mem: Mem,
    producer: Producer,
    consumer: Consumer,
    model: VecDeque<Model>,
    used: u32,
    armed: bool,
    armed_known: bool,
    tainted: bool,
    sequence: u64,
}

impl State {
    fn fresh(start: u32) -> State {
        let mut mem = Mem::new(MIN_CAPACITY);
        // SAFETY: `mem` owns the region and outlives the endpoints (both live
        // in this `State`, dropped together).
        let ring = unsafe { Ring::create(mem.base(), mem.len(), MIN_CAPACITY) }.unwrap();
        let (producer, consumer) = ring.endpoints_at(start);
        State {
            mem,
            producer,
            consumer,
            model: VecDeque::new(),
            used: 0,
            armed: false,
            armed_known: true,
            tainted: false,
            sequence: 1,
        }
    }

    fn push(&mut self, topic_len: usize, payload_len: usize) {
        let topic: String = (0..topic_len)
            .map(|i| (b'a' + (i % 26) as u8) as char)
            .collect();
        let payload: Vec<u8> = (0..payload_len)
            .map(|i| i as u8 ^ self.sequence as u8)
            .collect();
        let record = Record {
            sequence: self.sequence,
            publisher: 7,
            flags: 0,
            topic: &topic,
            payload: &payload,
        };
        let whole = aligned(record_bytes(topic_len, payload_len).unwrap()).unwrap();
        let result = self.producer.push(&record);
        if self.tainted {
            return;
        }
        if whole > MIN_CAPACITY {
            assert_eq!(result, Err(PushError::TooLong));
        } else if whole > MIN_CAPACITY - self.used {
            assert_eq!(result, Err(PushError::Full));
        } else {
            assert_eq!(result, Ok(()));
            self.used += whole;
            self.model.push_back(Model {
                sequence: self.sequence,
                topic,
                payload,
            });
            self.sequence += 1;
        }
    }

    fn pop(&mut self) {
        let poisoned = self.consumer.is_poisoned();
        let got = self.consumer.pop();
        if poisoned {
            assert!(got.is_err(), "a poisoned consumer stays poisoned");
            return;
        }
        if self.tainted {
            if let Ok(Some(record)) = got {
                assert!(record.payload.len() + record.topic.len() <= MIN_CAPACITY as usize);
            }
            return;
        }
        let expect = self.model.pop_front();
        match (got, expect) {
            (Ok(None), None) => {}
            (Ok(Some(record)), Some(model)) => {
                assert_eq!(record.sequence, model.sequence);
                assert_eq!(record.topic, model.topic);
                assert_eq!(record.payload, &model.payload[..]);
                let len = record_bytes(model.topic.len(), model.payload.len()).unwrap();
                self.used -= aligned(len).unwrap();
            }
            (got, expect) => panic!("pop {got:?} but model had {expect:?}"),
        }
    }

    fn settle(&mut self) {
        let settled = self.consumer.settle();
        if self.tainted {
            return;
        }
        self.armed = true;
        match settled {
            Ok(Settled::More) => assert!(!self.model.is_empty()),
            Ok(Settled::Idle { .. }) => assert!(self.model.is_empty()),
            Err(error) => panic!("clean ring settled to {error:?}"),
        }
    }

    fn take_armed(&mut self) {
        let armed = self.producer.take_armed();
        if !self.tainted && self.armed_known {
            assert_eq!(armed, self.armed);
        }
        self.armed = false;
        self.armed_known = true;
    }
}

/// Run one script. Panics when an invariant breaks.
pub fn run(bytes: &[u8]) {
    let mut script = Script { bytes, at: 0 };
    let mut state = State::fresh(0);
    while let Some(op) = script.byte() {
        match op % 8 {
            0 | 1 => {
                let Some(sizes) = script.word() else { break };
                let topic = usize::from(sizes >> 9) + 1;
                let payload = usize::from(sizes & 0x1FF) * 37;
                state.push(topic, payload);
            }
            2 | 3 => state.pop(),
            4 => state.settle(),
            5 => state.take_armed(),
            6 => {
                let Some(target) = script.word() else { break };
                let Some(value) = script.byte() else { break };
                let header = [off::HEAD, off::TAIL, off::ARMED, off::STALLED, off::MAGIC];
                let offset = if target & 1 == 0 {
                    header[usize::from(target >> 1) % header.len()] + usize::from(target & 6)
                } else {
                    4096 + usize::from(target >> 1)
                };
                state.mem.scribble(offset, value);
                // The flags are advisory: scribbling them leaves the ring
                // clean, only the next wake is unknown.
                if (off::ARMED..off::ARMED + 4).contains(&offset) {
                    state.armed_known = false;
                } else if !(off::STALLED..off::STALLED + 4).contains(&offset) {
                    state.tainted = true;
                }
            }
            _ => {
                let Some(start) = script.word() else { break };
                assert!(state.mem.guards_intact());
                state = State::fresh(u32::MAX - u32::from(start) * 8);
            }
        }
    }
    assert!(
        state.mem.guards_intact(),
        "the ring wrote outside its region"
    );
}
