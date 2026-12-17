//! Tests of [`Reader`], the read protocol every runtime shares.

use std::cell::Cell;

use crate::fuzz::Mem;
use crate::{Kick, ReadError, Reader, Record, Ring, MIN_CAPACITY};

fn ring(mem: &mut Mem) -> Ring {
    // SAFETY: the test keeps `mem` alive for as long as the ring.
    unsafe { Ring::create(mem.base(), mem.len(), MIN_CAPACITY) }.unwrap()
}

fn event(sequence: u64) -> Record<'static> {
    Record {
        sequence,
        publisher: 7,
        flags: 0,
        topic: "a/b",
        payload: b"x",
    }
}

/// A kick that must not happen.
fn no_kick() -> Result<Kick, ()> {
    panic!("kicked an unstalled ring")
}

#[test]
fn a_new_reader_is_armed_so_the_first_write_signals() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let mut producer = ring.producer();
    let _reader = Reader::new(ring.consumer());
    producer.push(&event(1)).unwrap();
    assert!(
        producer.take_armed(),
        "a retained replay must wake a parked owner"
    );
}

#[test]
fn reads_in_order_then_none_without_a_kick() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let mut producer = ring.producer();
    let mut reader = Reader::new(ring.consumer());
    for sequence in 1..=3 {
        producer.push(&event(sequence)).unwrap();
    }
    for sequence in 1..=3 {
        let record = reader.next(no_kick).unwrap().unwrap();
        assert_eq!(record.sequence, sequence);
    }
    assert_eq!(reader.next(no_kick), Ok(None));
}

#[test]
fn a_stall_kicks_once_and_a_busy_broker_is_kicked_again() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let mut producer = ring.producer();
    let mut reader = Reader::new(ring.consumer());
    assert!(producer.stall());
    let kicks = Cell::new(0);
    let busy = || -> Result<Kick, ()> {
        kicks.set(kicks.get() + 1);
        Ok(Kick::Busy)
    };
    assert_eq!(reader.next(busy), Ok(None));
    assert!(reader.kick_owed());
    let sent = || -> Result<Kick, ()> {
        kicks.set(kicks.get() + 1);
        Ok(Kick::Sent)
    };
    assert_eq!(reader.next(sent), Ok(None));
    assert!(!reader.kick_owed());
    assert_eq!(kicks.get(), 2);
    assert_eq!(reader.next(no_kick), Ok(None));
}

#[test]
fn a_failed_kick_is_an_error() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let mut producer = ring.producer();
    let mut reader = Reader::new(ring.consumer());
    producer.stall();
    let gone = || -> Result<Kick, i64> { Err(-32) };
    assert_eq!(reader.next(gone), Err(ReadError::Kick(-32)));
}

#[test]
fn a_hang_up_ends_the_stream_after_the_last_record() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let mut producer = ring.producer();
    let mut reader = Reader::new(ring.consumer());
    producer.push(&event(1)).unwrap();
    reader.hang_up();
    assert_eq!(reader.next(no_kick).unwrap().map(|r| r.sequence), Some(1));
    assert_eq!(reader.next(no_kick), Err(ReadError::Gone));
}

#[test]
fn a_corrupt_ring_is_reported() {
    let mut mem = Mem::new(MIN_CAPACITY);
    let ring = ring(&mut mem);
    let mut reader = Reader::new(ring.consumer());
    // A head far past the tail: more than the ring can hold.
    mem.scribble(crate::off::HEAD + 2, 0x10);
    assert_eq!(reader.next(no_kick), Err(ReadError::Corrupt));
}
