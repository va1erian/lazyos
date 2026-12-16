//! Notification objects (issue #1047 E0; design note:
//! docs/architecture/event-rings-and-wait-sets.md, piece 1).
//!
//! A notification is a sticky 64-bit **pending** word and the wait-set items
//! watching it. A signaller ORs bits in; the first bit to land on a clear word
//! marks every watcher ready (`ipc::waitset`), and later signals before the
//! waiter takes the word cost one OR each: a burst is one wake. The waiter
//! takes the word (atomic exchange to zero) and then re-checks whatever the
//! bits stand for (a ring's indices, a queue), so the word is a hint, never
//! the truth, and no order of signal, take and park can lose a wake.
//!
//! `notify_create` makes two handles to one object: a **wait** end (`WAIT`:
//! take, peek, put in a wait set) and a **signal** end (`SIGNAL`). Either
//! end travels in a message as a `Notify` field and **moves**, like a
//! channel end: the sender's handle closes when the message is queued, and
//! the message holds the reference until the receiver's handle takes it
//! over. The object counts its ends (handles and messages in flight) per
//! kind:
//!
//! * a signal with no wait end left fails with `EPIPE`: how a producer
//!   learns its consumer died (the broker reaps a dead subscriber at once);
//! * the last signal end going sets [`PEER_GONE`] in the word and marks the
//!   watchers: how a consumer learns its producer died. The bit stays (a
//!   take leaves it), like a hang-up: the producer will not come back;
//! * the object is freed when both counts reach zero, and its watchers are
//!   marked so their sets report it gone.
//!
//! The kernel's own doorbells (raw input, display keys, `AF_INET`, child
//! exit, call completions) are objects whose signal end the kernel holds
//! (`waitset::kernel`), so they sit in a wait set like any other. Such an
//! object goes with its last wait end: nobody is left to ring for.
//!
//! Lock order: `CHANNELS` -> [`TABLE`] -> the wait-set table. Nothing is
//! woken under [`TABLE`]: a release returns the watchers to mark, and the
//! callers mark them (and so wake the waiters) with every lock dropped.

use alloc::vec::Vec;

use crate::ipc::slots::Slots;
use crate::sync::lock::Lock;

/// Bit of the pending word the kernel sets when the last signal end goes.
/// Signallers may not set it themselves.
pub const PEER_GONE: u64 = 1 << 63;

/// Why a notification op failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// No such object (freed, or never made).
    Gone,
    /// A signal with no wait end left: nobody will ever look.
    NoWaiter,
    /// Bits outside what a signaller may set (none, or [`PEER_GONE`]).
    BadBits,
    /// Too many objects in the system.
    Full,
}

/// One watcher: a wait-set item `(set object id, token)`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Watcher {
    pub set: u64,
    pub token: u64,
}

/// Watchers a [`Marks`] holds without allocating: the kernel's doorbells
/// ring from interrupt context, where the input bus promises no allocation,
/// and an object rarely sits in more than one set.
const INLINE_MARKS: usize = 4;

/// The watchers an op hands back to mark (with no lock held,
/// [`crate::ipc::waitset::mark_all`]).
pub struct Marks {
    inline: [Watcher; INLINE_MARKS],
    len: usize,
    /// The whole list when it does not fit inline (or came off a freed
    /// object).
    spill: Vec<Watcher>,
}

impl Marks {
    /// Nothing to mark.
    pub const fn none() -> Marks {
        Marks {
            inline: [Watcher { set: 0, token: 0 }; INLINE_MARKS],
            len: 0,
            spill: Vec::new(),
        }
    }

    /// A copy of `list`, on the stack when it fits.
    fn copy(list: &[Watcher]) -> Marks {
        let mut marks = Marks::none();
        if list.len() <= INLINE_MARKS {
            marks.inline[..list.len()].copy_from_slice(list);
            marks.len = list.len();
        } else {
            marks.spill = list.to_vec();
        }
        marks
    }

    fn owned(list: Vec<Watcher>) -> Marks {
        Marks {
            spill: list,
            ..Marks::none()
        }
    }
}

impl IntoIterator for Marks {
    type Item = Watcher;
    type IntoIter = core::iter::Chain<
        core::iter::Take<core::array::IntoIter<Watcher, INLINE_MARKS>>,
        alloc::vec::IntoIter<Watcher>,
    >;

    fn into_iter(self) -> Self::IntoIter {
        self.inline.into_iter().take(self.len).chain(self.spill)
    }
}

struct Object {
    pending: u64,
    /// Wait ends alive: handles plus messages carrying one.
    wait_ends: u32,
    /// Signal ends alive, the kernel's own included.
    signal_ends: u32,
    /// The kernel holds the only signal end ([`create_kernel`]).
    kernel: bool,
    watchers: Vec<Watcher>,
}

/// Every live object; an object id is `generation << 32 | index`.
static TABLE: Lock<Slots<Object>> = Lock::new("notify", Slots::new());

/// Most objects at once: a bound on kernel memory a task loop could take
/// (each user end is also a metered handle).
pub const MAX_OBJECTS: usize = 16 * 1024;

/// A new object with one wait end and `signal_ends` signal ends.
pub fn create(signal_ends: u32) -> Result<u64, Error> {
    insert(signal_ends, false)
}

/// A new kernel doorbell: one wait end, the kernel's signal end. It is
/// freed with its last wait end.
pub fn create_kernel() -> Result<u64, Error> {
    insert(1, true)
}

fn insert(signal_ends: u32, kernel: bool) -> Result<u64, Error> {
    let object = Object {
        pending: 0,
        wait_ends: 1,
        signal_ends,
        kernel,
        watchers: Vec::new(),
    };
    TABLE.lock().insert(object, MAX_OBJECTS).ok_or(Error::Full)
}

/// One more wait end of `id` (the kernel handing a task another handle to
/// its doorbell).
pub fn add_wait_end(id: u64) -> Result<(), Error> {
    let mut slots = TABLE.lock();
    let object = slots.get_mut(id).ok_or(Error::Gone)?;
    object.wait_ends += 1;
    Ok(())
}

/// OR `bits` into `id`'s word. The watchers to mark when the word went from
/// clear to set (empty otherwise): mark them with no lock held
/// ([`crate::ipc::waitset::mark_all`]). No bits is a probe: it changes and
/// wakes nothing, and still fails with [`Error::NoWaiter`] once the waiter
/// is gone, which is how a producer finds a dead consumer that never armed.
pub fn signal(id: u64, bits: u64) -> Result<Marks, Error> {
    if bits & PEER_GONE != 0 {
        return Err(Error::BadBits);
    }
    raise(id, bits, true)
}

/// [`signal`] for the kernel's own doorbells; `None` once the object is
/// gone (its last wait end closed), so the caller forgets it.
pub fn signal_kernel(id: u64, bits: u64) -> Option<Marks> {
    raise(id, bits, false).ok()
}

fn raise(id: u64, bits: u64, need_waiter: bool) -> Result<Marks, Error> {
    let mut slots = TABLE.lock();
    let object = slots.get_mut(id).ok_or(Error::Gone)?;
    if need_waiter && object.wait_ends == 0 {
        return Err(Error::NoWaiter);
    }
    let was = object.pending;
    object.pending |= bits;
    Ok(if was == 0 && bits != 0 {
        Marks::copy(&object.watchers)
    } else {
        Marks::none()
    })
}

/// Take `id`'s word, clearing it but [`PEER_GONE`].
pub fn take(id: u64) -> Result<u64, Error> {
    let mut slots = TABLE.lock();
    let object = slots.get_mut(id).ok_or(Error::Gone)?;
    let word = object.pending;
    object.pending &= PEER_GONE;
    Ok(word)
}

/// `id`'s word, left as it is.
pub fn peek(id: u64) -> Result<u64, Error> {
    let mut slots = TABLE.lock();
    Ok(slots.get_mut(id).ok_or(Error::Gone)?.pending)
}

/// `id`'s word; `None` once the object is gone. A wait set's level
/// re-check.
pub fn pending(id: u64) -> Option<u64> {
    let mut slots = TABLE.lock();
    slots.get_mut(id).map(|object| object.pending)
}

/// Watch `id` from wait-set item `watcher`.
pub fn watch(id: u64, watcher: Watcher) -> Result<(), Error> {
    let mut slots = TABLE.lock();
    let object = slots.get_mut(id).ok_or(Error::Gone)?;
    if !object.watchers.contains(&watcher) {
        object.watchers.push(watcher);
    }
    Ok(())
}

/// Stop watching `id` from `watcher` (a no-op once the object is gone).
pub fn unwatch(id: u64, watcher: Watcher) {
    let mut slots = TABLE.lock();
    if let Some(object) = slots.get_mut(id) {
        object.watchers.retain(|known| *known != watcher);
    }
}

/// Drop one end of `id` (`wait`: a wait end, else a signal end): a handle
/// closed, a message carrying the end discarded, or the kernel giving up its
/// own. Returns the watchers to mark (the last signal end went, or the
/// object was freed). A kernel doorbell is freed with its last wait end.
pub fn release(id: u64, wait: bool) -> Marks {
    let mut slots = TABLE.lock();
    let Some(object) = slots.get_mut(id) else {
        return Marks::none();
    };
    if wait {
        object.wait_ends = object.wait_ends.saturating_sub(1);
    } else {
        object.signal_ends = object.signal_ends.saturating_sub(1);
    }
    if object.wait_ends == 0 && (object.signal_ends == 0 || object.kernel) {
        return slots
            .remove(id)
            .map_or_else(Marks::none, |object| Marks::owned(object.watchers));
    }
    if !wait && object.signal_ends == 0 {
        let was = object.pending;
        object.pending |= PEER_GONE;
        if was == 0 {
            return Marks::copy(&object.watchers);
        }
    }
    Marks::none()
}

/// Live objects (tests: a leak shows as a count that never comes back).
pub fn live() -> usize {
    TABLE.lock().len()
}

/// `(wait ends, signal ends)` of `id` (tests).
#[cfg(lazyos_tests)]
pub fn ends(id: u64) -> Option<(u32, u32)> {
    let mut slots = TABLE.lock();
    slots
        .get_mut(id)
        .map(|object| (object.wait_ends, object.signal_ends))
}
