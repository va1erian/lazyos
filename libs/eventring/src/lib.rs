//! The event ring that carries a topic subscription's events from
//! `messengerd` to the subscriber (`docs/architecture/event-rings-and-wait-sets.md`,
//! piece 3).
//!
//! The subscriber creates a buffer, lays a ring in it ([`Ring::create`]) and
//! hands the buffer to the broker with its subscribe call; the broker
//! ([`Ring::attach`]) writes events into it and the subscriber reads them out
//! with no call at all:
//!
//! ```text
//! offset 0          header page (4096 bytes)
//!   0x00 magic  0x04 version  0x08 capacity (data bytes, a power of two)
//!   0x40 head     (producer byte position, free running u32)
//!   0x80 tail     (consumer byte position, free running u32)
//!   0xC0 armed    (consumer wants a wake, 0 or 1)
//!   0x100 stalled (producer holds events the ring had no room for, 0 or 1)
//! offset 4096       data, `capacity` bytes, read and written modulo capacity
//! ```
//!
//! **Records.** A record is a 24-byte header (`len: u32`, `flags: u16`,
//! `topic_len: u16`, `sequence: u64`, `publisher: u64`), the topic and the
//! payload; the next record starts at the next multiple of 8. A record may
//! wrap around the end of the data area (it is copied out in two pieces), so
//! any event up to the capacity fits and no slot size caps an event: the
//! broker's 8 KiB payload limit and the 16 KiB minimum capacity leave room.
//!
//! **The peer is hostile** (the `framering` rules). Each side keeps its own
//! position in private memory and only writes it to the header; the peer's
//! position and every length are read once and checked before use. A record
//! is copied into private memory before it is parsed, so the producer
//! rewriting it afterwards changes nothing the consumer looks at. A position
//! or length that cannot be right *poisons* the endpoint: every later call
//! fails with [`Error::Corrupt`]. A peer can garble or drop its own events,
//! never make this side touch memory outside the region, panic or loop.
//!
//! **Wake.** The ring has no blocking of its own; a notification object
//! does that. The consumer drains, [`Consumer::arm`]s, and looks again before
//! it sleeps; the producer, after a burst, signals only if
//! [`Producer::take_armed`] says the consumer asked. A ring the producer
//! could not fit everything into is marked stalled ([`Producer::stall`],
//! which always signals): the consumer that finds it after draining asks the
//! broker for the rest with one `Kick`.

#![no_std]

extern crate alloc;
#[cfg(any(test, feature = "fuzz"))]
extern crate std;

mod consumer;
#[cfg(any(test, feature = "fuzz"))]
pub mod fuzz;
mod producer;
mod reader;
mod record;

use core::sync::atomic::AtomicU32;

pub use consumer::{Consumer, Settled};
pub use producer::Producer;
pub use reader::{Kick, ReadError, Reader};
pub use record::{record_bytes, Record, FLAG_RETAINED, RECORD_HEADER};

/// Bytes of the header page; the data area starts here.
pub const HEADER_BYTES: usize = 4096;
/// Smallest data area: two of the largest events the broker carries.
pub const MIN_CAPACITY: u32 = 16 * 1024;
/// Largest data area.
pub const MAX_CAPACITY: u32 = 1024 * 1024;
/// What a subscriber that does not care asks for.
pub const DEFAULT_CAPACITY: u32 = MIN_CAPACITY;
/// Records start at multiples of this.
pub const ALIGN: u32 = 8;

/// `"EVRG"` little endian.
pub const MAGIC: u32 = 0x4752_5645;
/// Layout version; a ring of another version is refused at attach.
pub const VERSION: u32 = 1;

/// Header field offsets. Public so a test (or a debugger) can name the fields
/// a hostile peer would scribble on.
pub mod off {
    pub const MAGIC: usize = 0x00;
    pub const VERSION: usize = 0x04;
    pub const CAPACITY: usize = 0x08;
    pub const HEAD: usize = 0x40;
    pub const TAIL: usize = 0x80;
    pub const ARMED: usize = 0xC0;
    pub const STALLED: usize = 0x100;
}

/// Whether `capacity` is a legal data size: a power of two in
/// [`MIN_CAPACITY`]..=[`MAX_CAPACITY`].
pub const fn valid_capacity(capacity: u32) -> bool {
    capacity >= MIN_CAPACITY && capacity <= MAX_CAPACITY && capacity.is_power_of_two()
}

/// Bytes of shared memory a ring of `capacity` data bytes needs (0 for an
/// illegal capacity, so a caller cannot size a buffer for one).
pub const fn ring_bytes(capacity: u32) -> usize {
    if valid_capacity(capacity) {
        HEADER_BYTES + capacity as usize
    } else {
        0
    }
}

/// Why a ring could not be created or attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitError {
    /// The capacity is not a power of two in range.
    BadCapacity,
    /// The region is shorter than [`ring_bytes`].
    BadLength,
    /// The region is not 4-byte aligned (real buffers are page aligned).
    Misaligned,
    /// The header does not describe a fresh ring: wrong magic, version or
    /// capacity, or positions that are not zero.
    BadHeader,
}

/// A failure of a producer or consumer call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The peer's position or a record header cannot be right. The endpoint
    /// is poisoned; every later call returns this again.
    Corrupt,
}

/// Why [`Producer::push`] did not place a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushError {
    /// Not enough free bytes now; place it after the consumer drains.
    Full,
    /// Larger than the ring could ever hold; never truncated.
    TooLong,
    /// The endpoint is poisoned, see [`Error::Corrupt`].
    Corrupt,
}

/// A view of the ring's shared memory. It only computes addresses and copies
/// bytes; the producer and consumer own the protocol.
#[derive(Clone, Copy)]
pub(crate) struct Region {
    base: *mut u8,
    capacity: u32,
}

impl Region {
    pub(crate) fn capacity(&self) -> u32 {
        self.capacity
    }

    fn word(&self, offset: usize) -> &AtomicU32 {
        // SAFETY: `offset` is one of the header constants, inside the first
        // page and 4-byte aligned because `base` is (checked at construction).
        // The region stays mapped and is only accessed through atomics or
        // raw copies for the endpoint's lifetime (constructor contract).
        unsafe { AtomicU32::from_ptr(self.base.add(offset) as *mut u32) }
    }

    pub(crate) fn head(&self) -> &AtomicU32 {
        self.word(off::HEAD)
    }

    pub(crate) fn tail(&self) -> &AtomicU32 {
        self.word(off::TAIL)
    }

    pub(crate) fn armed(&self) -> &AtomicU32 {
        self.word(off::ARMED)
    }

    pub(crate) fn stalled(&self) -> &AtomicU32 {
        self.word(off::STALLED)
    }

    /// Copy `out.len()` bytes starting at byte position `at` (modulo the
    /// capacity) out of the data area, in two pieces when they wrap.
    pub(crate) fn read(&self, at: u32, out: &mut [u8]) {
        debug_assert!(out.len() <= self.capacity as usize);
        let start = (at & (self.capacity - 1)) as usize;
        let first = out.len().min(self.capacity as usize - start);
        let data = self.data();
        // SAFETY: `start + first <= capacity` and the rest (`out.len() -
        // first <= capacity`, callers bound `out` by the capacity) starts at
        // 0, so both source ranges lie in the data area. `out` is private
        // memory, so the ranges cannot overlap. A peer rewriting the source
        // meanwhile yields garbled bytes, never an out-of-bounds access.
        unsafe {
            core::ptr::copy_nonoverlapping(data.add(start), out.as_mut_ptr(), first);
            core::ptr::copy_nonoverlapping(data, out.as_mut_ptr().add(first), out.len() - first);
        }
    }

    /// Copy `bytes` into the data area at byte position `at` (modulo the
    /// capacity), in two pieces when they wrap.
    pub(crate) fn write(&self, at: u32, bytes: &[u8]) {
        debug_assert!(bytes.len() <= self.capacity as usize);
        let start = (at & (self.capacity - 1)) as usize;
        let first = bytes.len().min(self.capacity as usize - start);
        let data = self.data();
        // SAFETY: as in `read`, with the copies reversed: both destination
        // ranges lie in the data area and `bytes` is the caller's memory.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), data.add(start), first);
            core::ptr::copy_nonoverlapping(bytes.as_ptr().add(first), data, bytes.len() - first);
        }
    }

    fn data(&self) -> *mut u8 {
        // SAFETY: the region is at least `ring_bytes(capacity)` long, so the
        // data area starts inside it.
        unsafe { self.base.add(HEADER_BYTES) }
    }
}

/// One ring in shared memory, before it is split into its endpoint. The
/// subscriber, which allocates the buffer, calls [`Ring::create`]; the broker
/// calls [`Ring::attach`], which trusts nothing in the header.
pub struct Ring {
    region: Region,
}

impl Ring {
    fn check(base: *mut u8, len: usize, capacity: u32) -> Result<Region, InitError> {
        if !valid_capacity(capacity) {
            return Err(InitError::BadCapacity);
        }
        if len < ring_bytes(capacity) {
            return Err(InitError::BadLength);
        }
        if !(base as usize).is_multiple_of(4) {
            return Err(InitError::Misaligned);
        }
        Ok(Region { base, capacity })
    }

    /// Lay a fresh ring of `capacity` data bytes in `len` bytes at `base`,
    /// which no peer uses yet.
    ///
    /// # Safety
    /// `base` must be valid for reads and writes of `len` bytes and stay
    /// mapped while any endpoint made from this ring exists. The peer may
    /// modify the region at any time; this crate only touches it through
    /// atomics and raw copies, and the caller must not create a Rust
    /// reference into it.
    pub unsafe fn create(base: *mut u8, len: usize, capacity: u32) -> Result<Ring, InitError> {
        let region = Self::check(base, len, capacity)?;
        let header = |offset: usize, value: u32| {
            // SAFETY: inside the header page of a region the caller vouches for.
            unsafe { core::ptr::write_volatile(base.add(offset) as *mut u32, value) }
        };
        header(off::MAGIC, MAGIC);
        header(off::VERSION, VERSION);
        header(off::CAPACITY, capacity);
        header(off::HEAD, 0);
        header(off::TAIL, 0);
        header(off::ARMED, 0);
        header(off::STALLED, 0);
        Ok(Ring { region })
    }

    /// Attach to a ring the peer laid in a region of `len` bytes. The
    /// capacity comes from the header and is checked against the region, so
    /// the attacher needs no other word from the peer. Both positions must
    /// be zero: a ring is used from birth, never resumed.
    ///
    /// # Safety
    /// As [`Ring::create`].
    pub unsafe fn attach(base: *mut u8, len: usize) -> Result<Ring, InitError> {
        if len < HEADER_BYTES {
            return Err(InitError::BadLength);
        }
        if !(base as usize).is_multiple_of(4) {
            return Err(InitError::Misaligned);
        }
        let read = |offset: usize| {
            // SAFETY: inside the header page of a region the caller vouches
            // for (`len >= HEADER_BYTES`, checked above).
            unsafe { core::ptr::read_volatile(base.add(offset) as *const u32) }
        };
        let capacity = read(off::CAPACITY);
        let region = Self::check(base, len, capacity)?;
        let header_ok = read(off::MAGIC) == MAGIC
            && read(off::VERSION) == VERSION
            && read(off::HEAD) == 0
            && read(off::TAIL) == 0;
        if !header_ok {
            return Err(InitError::BadHeader);
        }
        Ok(Ring { region })
    }

    /// The producing endpoint (the broker). Make at most one per ring.
    pub fn producer(&self) -> Producer {
        Producer::new(self.region, 0)
    }

    /// The consuming endpoint (the subscriber). Make at most one per ring.
    pub fn consumer(&self) -> Consumer {
        Consumer::new(self.region, 0)
    }

    pub fn capacity(&self) -> u32 {
        self.region.capacity
    }

    /// Endpoints that start at byte position `start` instead of 0, with the
    /// header positions set to match. Lets a test cross the `u32` wrap point
    /// without writing four gigabytes.
    #[cfg(any(test, feature = "fuzz"))]
    pub fn endpoints_at(&self, start: u32) -> (Producer, Consumer) {
        let start = start & !(ALIGN - 1);
        let order = core::sync::atomic::Ordering::SeqCst;
        self.region.head().store(start, order);
        self.region.tail().store(start, order);
        (
            Producer::new(self.region, start),
            Consumer::new(self.region, start),
        )
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_reader;
