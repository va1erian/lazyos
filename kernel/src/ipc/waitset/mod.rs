//! Wait sets (issue #1047 E1; design note:
//! docs/architecture/event-rings-and-wait-sets.md, piece 2).
//!
//! A wait set is a persistent kernel object a task fills once with **items**
//! (`source, token`) and then parks on as often as it likes. Each item
//! registers a **watcher** on its source; when the source may have become
//! ready it marks its watchers, which appends the token to the set's
//! **ready list** and wakes the set's waiters. Nothing scans the system or
//! the set: a wake costs the watchers of the source that changed.
//!
//! Readiness is **level**, in one mode: [`wait::wait`] re-checks every
//! listed token's source before reporting it, keeps a token listed while its
//! source is ready, and drops the ones that are not. The caller consumes
//! with the source's own operation (`recv`, `notify_take`, `read`), so no
//! order of mark, check and park can lose a wake.
//!
//! Sources ([`Source`]): a channel endpoint (a message queued, or the peer
//! closed), a notification object (its word set, `ipc::notify`), and a
//! Linux descriptor (what `poll` would report). The kernel's own doorbells
//! are notification objects ([`kernel`]).
//!
//! Lock order: `CHANNELS` -> `notify::TABLE` -> [`SETS`] -> [`ENDPOINTS`];
//! the wake ([`channels::wake_parked`]) runs with none held.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::ipc::channels;
use crate::ipc::notify::{self, Watcher};
use crate::ipc::slots::Slots;
use crate::limits;
use crate::sync::lock::Lock;

mod check;
pub mod kernel;
pub mod objects;
pub mod wait;

#[allow(unused_imports)] // the suites name every flag
pub use check::{ERROR, HANGUP, READABLE, WRITABLE};
pub use objects::close_handle_for;

/// What an item watches.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// One side of a channel, by its endpoint object id.
    Endpoint(u64),
    /// A notification object, by id.
    Notify(u64),
    /// One of the waiting task's Linux descriptors.
    Fd(usize),
}

/// Why a wait-set op failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// No such set (closed, or not the caller's).
    Gone,
    /// The token is already in the set (add) or not in it (modify, remove).
    Token,
    /// The set holds [`limits`]' most items already.
    Full,
    /// Too many sets in the system.
    TooManySets,
    /// The source cannot be watched (it vanished while being added).
    Source,
}

struct Item {
    source: Source,
    /// The readiness the caller wants reported ([`READABLE`], [`WRITABLE`]);
    /// hang-ups and errors are always reported.
    interest: u32,
    /// The token is on the ready list.
    listed: bool,
    /// Bumped by every mark: a re-check drops a token only if nothing
    /// marked it since the check began.
    marks: u32,
}

struct Set {
    items: BTreeMap<u64, Item>,
    ready: VecDeque<u64>,
    /// Tasks parked in [`wait::wait`] on this set.
    waiters: Vec<usize>,
    /// Descriptor items: descriptors have no watcher lists yet, so every
    /// `notify_poll` marks them all ([`fd_changed`]).
    fds: usize,
}

static SETS: Lock<Slots<Set>> = Lock::new("waitset", Slots::new());
/// Watchers of channel endpoints, by endpoint object id: kept here rather
/// than in the channel, so the channel code only says "this side changed"
/// ([`endpoint_changed`]).
static ENDPOINTS: Lock<BTreeMap<u64, Vec<Watcher>>> = Lock::new("waitset-ep", BTreeMap::new());
/// Sets with descriptor items, so a `notify_poll` with none costs one load.
static FD_SETS: AtomicUsize = AtomicUsize::new(0);

fn set_mut(slots: &mut Slots<Set>, id: u64) -> Option<&mut Set> {
    slots.get_mut(id)
}

/// A new, empty set.
pub fn create() -> Result<u64, Error> {
    let set = Set {
        items: BTreeMap::new(),
        ready: VecDeque::new(),
        waiters: Vec::new(),
        fds: 0,
    };
    SETS.lock()
        .insert(set, limits::waitsets_total())
        .ok_or(Error::TooManySets)
}

/// Add item `token` watching `source` to set `id`. A source already ready is
/// listed at once.
pub fn add(id: u64, token: u64, source: Source, interest: u32) -> Result<(), Error> {
    {
        let mut slots = SETS.lock();
        let set = set_mut(&mut slots, id).ok_or(Error::Gone)?;
        if set.items.contains_key(&token) {
            return Err(Error::Token);
        }
        if set.items.len() >= limits::waitset_items() {
            return Err(Error::Full);
        }
        set.items.insert(
            token,
            Item {
                source,
                interest,
                listed: false,
                marks: 0,
            },
        );
        if matches!(source, Source::Fd(_)) {
            set.fds += 1;
            if set.fds == 1 {
                FD_SETS.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    let watcher = Watcher { set: id, token };
    let watched = match source {
        Source::Endpoint(endpoint) => {
            ENDPOINTS.lock().entry(endpoint).or_default().push(watcher);
            Ok(())
        }
        Source::Notify(object) => notify::watch(object, watcher).map_err(|_| Error::Source),
        Source::Fd(_) => Ok(()),
    };
    if let Err(error) = watched {
        let _ = remove(id, token);
        return Err(error);
    }
    // Whatever is ready already is found by the first wait's re-check.
    mark(watcher);
    Ok(())
}

/// Change item `token`'s interest.
pub fn modify(id: u64, token: u64, interest: u32) -> Result<(), Error> {
    {
        let mut slots = SETS.lock();
        let set = set_mut(&mut slots, id).ok_or(Error::Gone)?;
        set.items.get_mut(&token).ok_or(Error::Token)?.interest = interest;
    }
    mark(Watcher { set: id, token });
    Ok(())
}

/// Remove item `token` from set `id`, with its watcher.
pub fn remove(id: u64, token: u64) -> Result<(), Error> {
    let source = {
        let mut slots = SETS.lock();
        let set = set_mut(&mut slots, id).ok_or(Error::Gone)?;
        let item = set.items.remove(&token).ok_or(Error::Token)?;
        if item.listed {
            set.ready.retain(|listed| *listed != token);
        }
        if matches!(item.source, Source::Fd(_)) {
            set.fds -= 1;
            if set.fds == 0 {
                FD_SETS.fetch_sub(1, Ordering::Relaxed);
            }
        }
        item.source
    };
    unwatch(source, Watcher { set: id, token });
    Ok(())
}

fn unwatch(source: Source, watcher: Watcher) {
    match source {
        Source::Endpoint(endpoint) => {
            let mut endpoints = ENDPOINTS.lock();
            if let Some(list) = endpoints.get_mut(&endpoint) {
                list.retain(|known| *known != watcher);
                if list.is_empty() {
                    endpoints.remove(&endpoint);
                }
            }
        }
        Source::Notify(object) => notify::unwatch(object, watcher),
        Source::Fd(_) => {}
    }
}

/// Close set `id`: every item's watcher goes, and its waiters wake (to find
/// the set gone).
pub fn close(id: u64) {
    let (items, waiters) = {
        let Some(mut set) = SETS.lock().remove(id) else {
            return;
        };
        if set.fds > 0 {
            FD_SETS.fetch_sub(1, Ordering::Relaxed);
        }
        let items: Vec<(u64, Source)> = set
            .items
            .iter()
            .map(|(token, item)| (*token, item.source))
            .collect();
        (items, core::mem::take(&mut set.waiters))
    };
    for (token, source) in items {
        unwatch(source, Watcher { set: id, token });
    }
    for waiter in waiters {
        channels::wake_parked(waiter);
    }
}

/// List `watcher`'s token on its set's ready list and wake the set's
/// waiters. Takes [`SETS`]: call with no lock held but the source's own,
/// which must not be [`SETS`] or anything after it.
pub fn mark(watcher: Watcher) {
    let waiters = {
        let mut slots = SETS.lock();
        let Some(set) = set_mut(&mut slots, watcher.set) else {
            return;
        };
        let Some(item) = set.items.get_mut(&watcher.token) else {
            return;
        };
        item.marks = item.marks.wrapping_add(1);
        if !item.listed {
            item.listed = true;
            set.ready.push_back(watcher.token);
        }
        core::mem::take(&mut set.waiters)
    };
    for waiter in waiters {
        channels::wake_parked(waiter);
    }
}

/// [`mark`] every watcher in `watchers` (what a notification op returned).
pub fn mark_all(watchers: impl IntoIterator<Item = Watcher>) {
    for watcher in watchers {
        mark(watcher);
    }
}

/// Marks a caller holding `CHANNELS` could not make (the watchers of a
/// notification end dropped with an undelivered message), until
/// [`flush_deferred`].
static DEFERRED: Lock<Vec<Watcher>> = Lock::new("waitset-deferred", Vec::new());

/// Keep `watchers` for the next [`flush_deferred`]: for a caller that holds
/// a lock the marks may not nest under.
pub fn defer_marks(watchers: impl IntoIterator<Item = Watcher>) {
    let mut watchers = watchers.into_iter().peekable();
    if watchers.peek().is_some() {
        DEFERRED.lock().extend(watchers);
    }
}

/// Make the marks [`defer_marks`] kept. Call with no lock held.
pub fn flush_deferred() {
    let watchers = core::mem::take(&mut *DEFERRED.lock());
    mark_all(watchers);
}

/// Endpoint `endpoint` (an endpoint object id) may have changed: a message
/// arrived, or a side closed. Called by the channel code with `CHANNELS`
/// released (`pollstate::ring`).
pub fn endpoint_changed(endpoint: u64) {
    let watchers = {
        let endpoints = ENDPOINTS.lock();
        match endpoints.get(&endpoint) {
            Some(list) => list.clone(),
            None => return,
        }
    };
    mark_all(watchers);
}

/// A descriptor somewhere may have changed (`task::notify_poll`): list every
/// descriptor item of every set; the waits' re-checks keep the ready ones.
pub fn fd_changed() {
    if FD_SETS.load(Ordering::Relaxed) == 0 {
        return;
    }
    let mut watchers = Vec::new();
    {
        let mut slots = SETS.lock();
        for (id, set) in slots.iter_mut().filter(|(_, set)| set.fds > 0) {
            for (token, item) in set.items.iter() {
                if matches!(item.source, Source::Fd(_)) {
                    watchers.push(Watcher {
                        set: id,
                        token: *token,
                    });
                }
            }
        }
    }
    mark_all(watchers);
}

/// Items in set `id` (tests and the item quota).
pub fn len(id: u64) -> Option<usize> {
    let mut slots = SETS.lock();
    set_mut(&mut slots, id).map(|set| set.items.len())
}

/// Live sets (tests: a leak shows as a count that never comes back).
pub fn live() -> usize {
    SETS.lock().len()
}

/// Endpoints with at least one watcher (tests).
pub fn watched_endpoints() -> usize {
    ENDPOINTS.lock().len()
}
