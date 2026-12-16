//! The kernel's doorbells as notification objects (issue #1047 E1).
//!
//! A task asks for the doorbell of one kernel source ([`Kind`]) and gets the
//! wait end of a notification object whose signal end the kernel keeps; the
//! source's ring point signals it ([`signal`]), so the doorbell sits in a
//! wait set beside endpoints, other notifications and descriptors. There is
//! no bitmask in the ABI any more: a new source is a new [`Kind`].
//!
//! The word is a hint, as for every notification: after taking it the task
//! drains the source itself (reads its raw ring, the display key queue, the
//! `AF_INET` table, reaps its children, drains its call completions) until
//! it is empty. A doorbell is signalled once when it is opened, so a source
//! that already holds work is looked at.
//!
//! Who may open which: raw input, the consumer that holds a raw ring
//! (`inputd`); display keys, the display owner (the compositor); `AF_INET`,
//! the attached `netd`; child exit and call completions, any task (each
//! signals only its own).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::ops::Bound;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::mark_all;
use crate::ipc::notify;
use crate::sync::lock::Lock;

/// A kernel source with a doorbell.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[repr(u8)]
pub enum Kind {
    /// The caller's raw input ring has records (`inputd`).
    RawInput = 1,
    /// The display input queue has a key (the compositor).
    DisplayKeys = 2,
    /// An application acted on an `AF_INET` socket (the attached `netd`).
    Inet = 3,
    /// A child of the caller's process finished and waits to be reaped.
    Child = 4,
    /// One of the caller's own calls ended (its completion queue).
    Calls = 5,
}

/// Every kind, for a task's teardown.
const ALL: [Kind; 5] = [
    Kind::RawInput,
    Kind::DisplayKeys,
    Kind::Inet,
    Kind::Child,
    Kind::Calls,
];

impl Kind {
    /// The kind for an ABI number.
    pub fn from_number(number: u64) -> Option<Kind> {
        Some(match number {
            1 => Kind::RawInput,
            2 => Kind::DisplayKeys,
            3 => Kind::Inet,
            4 => Kind::Child,
            5 => Kind::Calls,
            _ => return None,
        })
    }
}

/// Why a doorbell could not be opened.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The caller does not own the source.
    NotOwner,
    /// No object could be made.
    Full,
}

/// The object of each `(task slot, kind)` that asked for one.
static OBJECTS: Lock<BTreeMap<(usize, Kind), u64>> = Lock::new("kdoorbell", BTreeMap::new());
/// Objects per kind, so a ring with nobody listening costs one load.
static COUNT: [AtomicUsize; 6] = [const { AtomicUsize::new(0) }; 6];

/// Whether `me` may open `kind`'s doorbell.
fn allowed(kind: Kind, me: usize) -> bool {
    match kind {
        Kind::RawInput => crate::input::bus::is_consumer(me),
        Kind::DisplayKeys => crate::display::is_input_owner(me),
        Kind::Inet => crate::ipc::inet::bell::is_owner(me),
        Kind::Child | Kind::Calls => true,
    }
}

/// The object behind `me`'s `kind` doorbell, made on first use, with one
/// more wait end taken for the caller's new handle.
pub fn open(kind: Kind, me: usize) -> Result<u64, Error> {
    if !allowed(kind, me) {
        return Err(Error::NotOwner);
    }
    let id = {
        let mut objects = OBJECTS.lock();
        // A takeover swaps the `AF_INET` owner before its `release` takes
        // this lock: looking again under it means an old owner either sees
        // the swap here or has its entry removed by that `release`, never
        // keeps a doorbell that would not hang up (an atomic load, no lock).
        if kind == Kind::Inet && !allowed(kind, me) {
            return Err(Error::NotOwner);
        }
        match objects.get(&(me, kind)) {
            Some(&id) if notify::add_wait_end(id).is_ok() => id,
            _ => {
                let id = notify::create_kernel().map_err(|_| Error::Full)?;
                if objects.insert((me, kind), id).is_none() {
                    COUNT[kind as usize].fetch_add(1, Ordering::Relaxed);
                }
                id
            }
        }
    };
    // Look once: the source may hold work already.
    mark_all(notify::signal_kernel(id, 1).unwrap_or_else(notify::Marks::none));
    Ok(id)
}

/// Ring `slot`'s `kind` doorbell, if it has one. Takes the notification and
/// wait-set locks and wakes: call with no lock held that those nest under.
pub fn signal(slot: usize, kind: Kind) {
    if COUNT[kind as usize].load(Ordering::Relaxed) == 0 {
        return;
    }
    let id = OBJECTS.lock().get(&(slot, kind)).copied();
    if let Some(id) = id {
        ring(id);
    }
}

/// Signal `id`. Nothing is freed or allocated here (this runs from
/// interrupt context): an entry whose object went with its last wait end is
/// replaced at the next open, or dropped when the task goes.
fn ring(id: u64) {
    if let Some(watchers) = notify::signal_kernel(id, 1) {
        mark_all(watchers);
    }
}

/// Ring the child-exit doorbell of every thread of `parent`'s process that
/// has one (a child belongs to the process, not the thread).
pub fn signal_child(parent: usize) {
    if COUNT[Kind::Child as usize].load(Ordering::Relaxed) == 0 {
        return;
    }
    // Batches on the stack, the map lock dropped for each ring: this runs
    // from the exit and signal paths, which may not allocate.
    const BATCH: usize = 16;
    let mut after: Option<(usize, Kind)> = None;
    loop {
        let mut batch = [(0usize, 0u64); BATCH];
        let mut count = 0;
        {
            let objects = OBJECTS.lock();
            let rest = match after {
                None => objects.range(..),
                Some(key) => objects.range((Bound::Excluded(key), Bound::Unbounded)),
            };
            for (key, id) in rest {
                after = Some(*key);
                if key.1 == Kind::Child {
                    batch[count] = (key.0, *id);
                    count += 1;
                    if count == BATCH {
                        break;
                    }
                }
            }
        }
        for &(slot, id) in &batch[..count] {
            if slot == parent || crate::task::childbell::in_same_process(slot, parent) {
                ring(id);
            }
        }
        if count < BATCH {
            return;
        }
    }
}

/// `me`'s call-completion object, if it asked for one (a wait set holding
/// it bounds its park by `me`'s call deadlines).
pub fn calls_object(me: usize) -> Option<u64> {
    if COUNT[Kind::Calls as usize].load(Ordering::Relaxed) == 0 {
        return None;
    }
    OBJECTS.lock().get(&(me, Kind::Calls)).copied()
}

/// The kernel drops its signal end of `slot`'s `kind` doorbell: a wait end
/// still held reports the peer gone (a hang-up in the wait set holding it),
/// and the slot's next open makes a new object. Used when the source passes
/// to another task (the `AF_INET` table's next `netd`) and when the task
/// goes. Takes the doorbell, notification and wait-set locks and wakes: call
/// with no lock held that those nest under.
pub fn release(slot: usize, kind: Kind) {
    let gone = OBJECTS.lock().remove(&(slot, kind));
    if let Some(id) = gone {
        COUNT[kind as usize].fetch_sub(1, Ordering::Relaxed);
        mark_all(notify::release(id, false));
    }
}

/// Task `slot` is gone: the kernel drops its signal end of each of the
/// slot's doorbells ([`release`]), so the slot's next owner starts with
/// none.
pub fn teardown_task(slot: usize) {
    for kind in ALL {
        release(slot, kind);
    }
}

/// Doorbell objects alive (tests): an entry whose object went with its last
/// wait end is forgotten at its next ring, and not counted here.
pub fn live() -> usize {
    let ids: Vec<u64> = OBJECTS.lock().values().copied().collect();
    ids.into_iter()
        .filter(|id| notify::pending(*id).is_some())
        .count()
}
