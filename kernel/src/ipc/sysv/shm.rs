//! Shared memory segments: `shmget`, `shmat`, `shmdt`, `shmctl`.
//!
//! A segment is memory of its own ([`Memfd`]): its pages are its creator's to
//! pay for, and come with the first use. The Linux layer maps them
//! (`process::linux::sysv::attach`) and leaves an [`Attachment`] with the
//! address space for as long as they are mapped there, which is what counts a
//! segment's users. A program that speaks Messenger reads and writes the same
//! bytes by the segment's id.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

use super::table::{self, Table};
use super::{caller_pid, judge_for, Error, Get, Header, Which, ALTER, PRIVATE, READ};
use crate::fs::vfs::Id;
use crate::ipc::credentials;
use crate::mem::memfd::{self, Memfd, MemfdError};
use crate::mem::PAGE_SIZE;
use crate::sync::lock::Lock;
use crate::{task, wallclock};

static SEGMENTS: Lock<Table<Segment>> = Lock::new("System V shared memory", Table::new());

/// A shared memory segment.
pub struct Segment {
    memory: Arc<Memfd>,
    size: u64,
    creator: usize,
    attached: AtomicUsize,
    /// Who asked to attach or detach it last, and when each happened; zeros
    /// before the first time.
    last: AtomicUsize,
    attached_at: AtomicI64,
    detached_at: AtomicI64,
    /// It was removed, and goes with its last user.
    going: AtomicBool,
    /// Its owner wants it kept in memory, as all memory here is.
    locked: AtomicBool,
}

/// What a segment is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stat {
    pub header: Header,
    /// It was removed, and goes with its last user.
    pub removed: bool,
    /// `SHM_LOCK` was asked for it.
    pub locked: bool,
    pub size: u64,
    pub attached: usize,
    /// The processes that made it and attached or detached it last.
    pub creator: usize,
    pub last: usize,
    pub attached_at: i64,
    pub detached_at: i64,
    /// Bytes of it that take memory.
    pub resident: u64,
}

impl From<MemfdError> for Error {
    fn from(error: MemfdError) -> Error {
        match error {
            MemfdError::NoSpace | MemfdError::NoMemory => Error::NoMemory,
            MemfdError::TooBig => Error::Invalid,
        }
    }
}

/// Most bytes of one segment, and of all together with every `memfd`.
pub fn size_max() -> u64 {
    memfd::page_budget() as u64 * PAGE_SIZE
}

impl Segment {
    fn new(size: u64) -> Result<Segment, Error> {
        let me = task::current();
        let (payer, owner) = (credentials::payer_of(me), credentials::of(me).uid);
        let memory = Memfd::new("sysv", payer, owner).ok_or(Error::NoMemory)?;
        memory.set_size(size.next_multiple_of(PAGE_SIZE))?;
        Ok(Segment {
            memory,
            size,
            creator: caller_pid(),
            attached: AtomicUsize::new(0),
            last: AtomicUsize::new(0),
            attached_at: AtomicI64::new(0),
            detached_at: AtomicI64::new(0),
            going: AtomicBool::new(false),
            locked: AtomicBool::new(false),
        })
    }

    fn stat(&self, header: Header) -> Stat {
        Stat {
            header,
            removed: self.going.load(Ordering::Acquire),
            locked: self.locked.load(Ordering::Acquire),
            size: self.size,
            attached: self.attached.load(Ordering::Acquire),
            creator: self.creator,
            last: self.last.load(Ordering::Acquire),
            attached_at: self.attached_at.load(Ordering::Acquire),
            detached_at: self.detached_at.load(Ordering::Acquire),
            resident: self.memory.resident_pages() as u64 * PAGE_SIZE,
        }
    }

    /// One more address space has it, or one fewer.
    fn count(&self, more: bool) -> usize {
        let now = wallclock::unix_secs();
        if more {
            self.attached_at.store(now, Ordering::Release);
            self.attached.fetch_add(1, Ordering::AcqRel) + 1
        } else {
            self.detached_at.store(now, Ordering::Release);
            self.attached.fetch_sub(1, Ordering::AcqRel) - 1
        }
    }

    /// The caller attached it or is about to detach it. An address space that
    /// is copied or that ends does not say so: whoever clears it away is not
    /// the process that had it.
    pub fn used_by_caller(&self) {
        self.last.store(caller_pid(), Ordering::Release);
    }
}

/// A segment in use by an address space. A copy of the address space has one of
/// its own.
pub struct Attachment {
    segment: Arc<Segment>,
    id: i32,
    writable: bool,
}

impl Attachment {
    fn new(segment: &Arc<Segment>, id: i32, writable: bool) -> Attachment {
        segment.count(true);
        Attachment {
            segment: Arc::clone(segment),
            id,
            writable,
        }
    }

    pub fn segment(&self) -> Arc<Segment> {
        Arc::clone(&self.segment)
    }

    /// The memory, to map.
    pub fn memory(&self) -> &Memfd {
        &self.segment.memory
    }

    /// Bytes to map: whole pages.
    pub fn mapped_size(&self) -> u64 {
        self.segment.memory.size()
    }

    /// Whether the mapping may be written to, now or later.
    pub fn writable(&self) -> bool {
        self.writable
    }
}

impl Clone for Attachment {
    fn clone(&self) -> Attachment {
        Attachment::new(&self.segment, self.id, self.writable)
    }
}

impl Drop for Attachment {
    /// Dropped with no lock held: the last user of a removed segment takes it
    /// out of the table.
    fn drop(&mut self) {
        if self.segment.count(false) > 0 {
            return;
        }
        let gone = {
            let mut table = SEGMENTS.lock();
            let removed = table
                .entry(self.id)
                .is_ok_and(|entry| entry.object.going.load(Ordering::Acquire));
            removed.then(|| table.take(self.id))
        };
        drop(gone);
    }
}

/// The id of the segment with `get.key`, or of a new one of `size` bytes, all
/// zero. An existing one must have as many.
pub fn get(caller: Id, get: &Get, size: u64) -> Result<i32, Error> {
    let suits = |segment: &Segment| match size <= segment.size {
        true => Ok(()),
        false => Err(Error::Invalid),
    };
    table::get(&SEGMENTS, caller, get, suits, || {
        if size == 0 || size > size_max() {
            return Err(Error::Invalid);
        }
        Segment::new(size)
    })
}

/// The segment with `id`, for the caller's address space to map.
pub fn attach(caller: Id, id: i32, writable: bool, exec: bool) -> Result<Attachment, Error> {
    let want = READ | if writable { ALTER } else { 0 } | u16::from(exec);
    let segment = table::open(&SEGMENTS, caller, id, want)?;
    segment.used_by_caller();
    Ok(Attachment::new(&segment, id, writable))
}

/// Up to `len` bytes from `offset`; fewer at the end.
pub fn read(caller: Id, id: i32, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
    let segment = table::open(&SEGMENTS, caller, id, READ)?;
    let left = usize::try_from(segment.size.saturating_sub(offset)).unwrap_or(usize::MAX);
    let mut data = Vec::new();
    data.try_reserve_exact(len.min(left))
        .map_err(|_| Error::NoMemory)?;
    data.resize(len.min(left), 0);
    let got = segment.memory.read_at(offset, &mut data);
    data.truncate(got);
    Ok(data)
}

/// Put `data` at `offset`; it must fit.
pub fn write(caller: Id, id: i32, offset: u64, data: &[u8]) -> Result<(), Error> {
    let segment = table::open(&SEGMENTS, caller, id, ALTER)?;
    offset
        .checked_add(data.len() as u64)
        .filter(|end| *end <= segment.size)
        .ok_or(Error::Invalid)?;
    segment.memory.write_at(offset, data)?;
    Ok(())
}

/// What the segment is.
pub fn stat(caller: Id, which: Which) -> Result<Stat, Error> {
    let (header, segment) = table::inspect(&SEGMENTS, caller, which)?;
    Ok(segment.stat(header))
}

/// Every segment there is.
pub fn list(caller: Id) -> Result<Vec<Stat>, Error> {
    let segments = table::list(&SEGMENTS, caller)?;
    Ok(segments
        .into_iter()
        .map(|(header, segment)| segment.stat(header))
        .collect())
}

/// Give the segment another owner, group and mode.
pub fn hand_over(caller: Id, id: i32, owner: (u32, u32), mode: u16) -> Result<(), Error> {
    table::hand_over(&SEGMENTS, caller, id, owner, mode).map(drop)
}

/// Note whether the owner wants the segment kept in memory. Nothing is ever
/// written out of it, so there is nothing to do.
pub fn set_locked(caller: Id, id: i32, locked: bool) -> Result<(), Error> {
    judge_for(caller, ALTER)?;
    let mut table = SEGMENTS.lock();
    let entry = table::manage(&mut table, caller, id)?;
    entry.object.locked.store(locked, Ordering::Release);
    Ok(())
}

/// What all segments take.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Usage {
    pub segments: usize,
    /// The highest place of one.
    pub highest: usize,
    /// Their sizes together, and how much of it takes memory.
    pub size: u64,
    pub resident: u64,
}

pub fn usage(caller: Id) -> Result<Usage, Error> {
    let (segments, highest) = table::usage(&SEGMENTS, caller)?;
    let all: Vec<Arc<Segment>> = {
        let table = SEGMENTS.lock();
        table
            .iter()
            .map(|entry| Arc::clone(&entry.object))
            .collect()
    };
    let (mut size, mut resident) = (0, 0);
    for segment in all {
        size += segment.size;
        resident += segment.memory.resident_pages() as u64 * PAGE_SIZE;
    }
    Ok(Usage {
        segments,
        highest,
        size,
        resident,
    })
}

/// Take the segment away: at once, or when its last user lets go. Until then
/// its id leads to it and its key does not.
pub fn remove(caller: Id, id: i32) -> Result<(), Error> {
    judge_for(caller, ALTER)?;
    let gone = {
        let mut table = SEGMENTS.lock();
        let entry = table::manage(&mut table, caller, id)?;
        entry.header.key = PRIVATE;
        entry.header.changed = wallclock::unix_secs();
        entry.object.going.store(true, Ordering::Release);
        let unused = entry.object.attached.load(Ordering::Acquire) == 0;
        unused.then(|| table.take(id))
    };
    drop(gone);
    Ok(())
}
