//! Unit, hostile-peer and stress tests of the event ring.

use std::string::String;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::vec::Vec;

use crate::fuzz::{self, Mem};
use crate::{
    off, ring_bytes, Error, InitError, PushError, Record, Ring, Settled, FLAG_RETAINED,
    MAX_CAPACITY, MIN_CAPACITY,
};

fn ring(mem: &mut Mem) -> Ring {
    // SAFETY: the test keeps `mem` alive for as long as the ring.
    unsafe { Ring::create(mem.base(), mem.len(), MIN_CAPACITY) }.unwrap()
}

fn event<'a>(sequence: u64, topic: &'a str, payload: &'a [u8]) -> Record<'a> {
    Record {
        sequence,
        publisher: 42,
        flags: 0,
        topic,
        payload,
    }
}

#[test]
fn an_event_round_trips() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let (mut producer, mut consumer) = (ring.producer(), ring.consumer());
    let mut sent = event(9, "system/theme", b"dark");
    sent.flags = FLAG_RETAINED;
    producer.push(&sent).unwrap();
    assert_eq!(consumer.pop().unwrap(), Some(sent));
    assert_eq!(consumer.pop().unwrap(), None);
    assert!(producer.is_empty().unwrap());
}

#[test]
fn records_wrap_around_the_end() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let (mut producer, mut consumer) = ring.endpoints_at(MIN_CAPACITY - 40);
    let payload: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
    for sequence in 1..20 {
        producer.push(&event(sequence, "a/b", &payload)).unwrap();
        let got = consumer.pop().unwrap().unwrap();
        assert_eq!((got.sequence, got.payload), (sequence, &payload[..]));
    }
}

#[test]
fn positions_cross_the_u32_wrap() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let (mut producer, mut consumer) = ring.endpoints_at(u32::MAX - 100);
    for sequence in 1..2000 {
        producer.push(&event(sequence, "t", b"0123456789")).unwrap();
        assert_eq!(consumer.pop().unwrap().unwrap().sequence, sequence);
    }
}

#[test]
fn a_full_ring_refuses_until_drained() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let (mut producer, mut consumer) = (ring.producer(), ring.consumer());
    let payload = [7u8; 1000];
    let mut placed = 0;
    while producer.push(&event(placed + 1, "t", &payload)).is_ok() {
        placed += 1;
    }
    // 1000 + 24 + 1 = 1025 bytes, 1032 aligned: 15 fit in 16 KiB.
    assert_eq!(placed, 15);
    assert_eq!(
        producer.push(&event(99, "t", &payload)),
        Err(PushError::Full)
    );
    consumer.pop().unwrap().unwrap();
    assert_eq!(producer.push(&event(99, "t", &payload)), Ok(()));
}

#[test]
fn an_event_larger_than_the_ring_is_refused_not_cut() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let mut producer = ring.producer();
    let payload = std::vec![0u8; MIN_CAPACITY as usize];
    assert_eq!(
        producer.push(&event(1, "t", &payload)),
        Err(PushError::TooLong)
    );
    let long_topic: String = core::iter::repeat_n('x', 70_000).collect();
    assert_eq!(
        producer.push(&event(1, &long_topic, b"")),
        Err(PushError::TooLong)
    );
}

#[test]
fn settle_arms_and_reports_a_late_record() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let (mut producer, mut consumer) = (ring.producer(), ring.consumer());
    assert_eq!(consumer.settle(), Ok(Settled::Idle { kick: false }));
    producer.push(&event(1, "t", b"x")).unwrap();
    assert!(producer.take_armed(), "the consumer asked for a wake");
    assert!(!producer.take_armed(), "one wake per burst");
    assert_eq!(consumer.settle(), Ok(Settled::More));
    consumer.pop().unwrap().unwrap();
    assert_eq!(consumer.settle(), Ok(Settled::Idle { kick: false }));
}

#[test]
fn a_stall_signals_once_and_asks_for_one_kick() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let (mut producer, mut consumer) = (ring.producer(), ring.consumer());
    assert!(producer.stall());
    assert!(!producer.stall(), "already stalled: no second signal");
    assert_eq!(consumer.settle(), Ok(Settled::Idle { kick: true }));
    assert_eq!(consumer.settle(), Ok(Settled::Idle { kick: false }));
    assert!(producer.stall(), "a new stall after the kick signals again");
}

#[test]
fn attach_checks_the_header() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let (base, len) = (mem.base(), mem.len());
    ring(&mut mem);
    // SAFETY: `mem` outlives every ring made here.
    let attach = |mem: &mut Mem| unsafe { Ring::attach(mem.base(), len) }.map(|r| r.capacity());
    assert_eq!(attach(&mut mem), Ok(MIN_CAPACITY));
    // SAFETY: as above.
    assert_eq!(
        unsafe { Ring::attach(base, 100) }.err(),
        Some(InitError::BadLength)
    );
    let mut bad = |offset: usize, value: u8, why: InitError| {
        ring(&mut mem);
        mem.scribble(offset, value);
        assert_eq!(attach(&mut mem).err(), Some(why), "offset {offset:#x}");
    };
    bad(off::MAGIC, 0, InitError::BadHeader);
    bad(off::VERSION, 9, InitError::BadHeader);
    bad(off::HEAD, 8, InitError::BadHeader);
    bad(off::TAIL, 8, InitError::BadHeader);
    bad(off::CAPACITY + 1, 0x41, InitError::BadCapacity);
    bad(off::CAPACITY + 1, 0x80, InitError::BadLength);
    assert_eq!(ring_bytes(MAX_CAPACITY * 2), 0);
    assert_eq!(ring_bytes(MIN_CAPACITY + 8), 0);
}

#[test]
fn an_impossible_head_poisons_the_consumer_for_good() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let mut consumer = ring.consumer();
    mem.scribble(off::HEAD + 2, 0x10);
    assert_eq!(consumer.pop(), Err(Error::Corrupt));
    mem.scribble(off::HEAD + 2, 0);
    assert_eq!(consumer.pop(), Err(Error::Corrupt));
    assert!(consumer.is_poisoned());
}

#[test]
fn an_impossible_tail_poisons_the_producer() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let mut producer = ring.producer();
    mem.scribble(off::TAIL, 3);
    assert_eq!(producer.push(&event(1, "t", b"x")), Err(PushError::Corrupt));
    assert!(producer.is_poisoned());
}

#[test]
fn a_bad_record_header_poisons_the_consumer() {
    let cases: [(usize, u8); 3] = [
        (0, 3),    // len below the header
        (2, 1),    // len beyond what was written
        (6, 0xFF), // topic longer than the record
    ];
    for (byte, value) in cases {
        let mut mem = Mem::new(MIN_CAPACITY);
        let ring = ring(&mut mem);
        let (mut producer, mut consumer) = (ring.producer(), ring.consumer());
        producer.push(&event(1, "t", b"payload")).unwrap();
        mem.scribble(4096 + byte, value);
        assert_eq!(consumer.pop(), Err(Error::Corrupt), "byte {byte}");
    }
}

#[test]
fn a_topic_that_is_not_text_poisons_the_consumer() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let (mut producer, mut consumer) = (ring.producer(), ring.consumer());
    producer.push(&event(1, "t", b"payload")).unwrap();
    mem.scribble(4096 + 24, 0xFF);
    assert_eq!(consumer.pop(), Err(Error::Corrupt));
}

#[test]
fn seeded_scripts_hold_the_model() {
    let mut rng = fuzzkit::Rng::new(0x6576_7267);
    for _ in 0..3000 {
        let len = rng.range(1, 600) as usize;
        fuzz::run(&rng.bytes(len));
    }
}

/// A producer and a consumer on two threads with the arm protocol and a
/// flag standing in for the notification: every event arrives, in order,
/// and the consumer never sleeps on a ring that holds one (a lost wake
/// would hang the test).
#[test]
fn two_threads_lose_no_event_and_no_wake() {
    const EVENTS: u64 = 200_000;
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let (mut producer, mut consumer) = (ring.producer(), ring.consumer());
    let bell = Arc::new(AtomicBool::new(false));
    let sleeps = Arc::new(AtomicU64::new(0));
    let (bell_p, bell_c, sleeps_c) = (bell.clone(), bell.clone(), sleeps.clone());
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut sequence = 1;
            while sequence <= EVENTS {
                let payload = sequence.to_le_bytes();
                let len = (sequence % 300) as usize;
                let body: Vec<u8> = payload.iter().copied().cycle().take(len + 8).collect();
                match producer.push(&event(sequence, "s/t", &body)) {
                    Ok(()) => sequence += 1,
                    Err(PushError::Full) => std::thread::yield_now(),
                    Err(error) => panic!("{error:?}"),
                }
                if producer.take_armed() {
                    bell_p.store(true, Ordering::SeqCst);
                }
            }
        });
        scope.spawn(move || {
            let mut expect = 1;
            while expect <= EVENTS {
                while let Some(record) = consumer.pop().unwrap() {
                    assert_eq!(record.sequence, expect);
                    assert_eq!(&record.payload[..8], &expect.to_le_bytes());
                    expect += 1;
                }
                if consumer.settle().unwrap() == Settled::More {
                    continue;
                }
                if expect > EVENTS {
                    break;
                }
                sleeps_c.fetch_add(1, Ordering::Relaxed);
                while !bell_c.swap(false, Ordering::SeqCst) {
                    std::hint::spin_loop();
                }
            }
        });
    });
    assert!(
        sleeps.load(Ordering::Relaxed) > 0,
        "the consumer slept at least once"
    );
    drop(bell);
}
