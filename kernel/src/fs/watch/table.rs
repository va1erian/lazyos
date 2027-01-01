//! Who watches what, and what each has still to be told.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::{Watcher, ALL, DELETE_SELF, IGNORED, OVERFLOW, UNMOUNT};
use crate::sync::lock::Lock;

mod steps;
pub(super) use steps::{close, ended, retarget};

/// Most watchers one user has at a time.
pub const INSTANCES_MAX: usize = 32;
/// Most marks one user's watchers hold together, and the bytes they cost:
/// their paths and [`MARK_COST`] each.
pub const WATCHES_MAX: usize = 8192;
pub const WATCH_BYTES_MAX: usize = 1 << 20;
/// Most events one watcher keeps, and their bytes.
pub const EVENTS_MAX: usize = 1024;
pub const EVENT_BYTES_MAX: usize = 128 * 1024;

/// What a mark and an event cost besides their text.
const MARK_COST: usize = 64;
const EVENT_COST: usize = 48;

/// One thing that happened.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Event {
    /// Which mark, or -1 for [`OVERFLOW`].
    pub watch: i32,
    pub kind: u32,
    /// The same, and not 0, on both halves of a rename.
    pub cookie: u32,
    /// The entry of the watched directory it happened to; empty when it was
    /// the watched file itself.
    pub name: String,
}

impl Event {
    fn cost(&self) -> usize {
        self.name.len() + EVENT_COST
    }
}

/// One watcher's interest in one name.
struct Mark {
    watcher: u64,
    watch: i32,
    /// The events asked for.
    mask: u32,
    /// It ends with the first event.
    once: bool,
    /// What it cost its user.
    cost: usize,
}

/// What belongs to one watcher.
struct Queue {
    object: Weak<Watcher>,
    uid: u32,
    /// The names of its marks.
    marks: BTreeMap<i32, String>,
    last: i32,
    events: VecDeque<Event>,
    bytes: usize,
    /// Events so far: freshness for edge-triggered `epoll`.
    count: u64,
}

impl Queue {
    fn push(&mut self, event: Event) {
        // Twice the same in a row is told once.
        if self.events.back() == Some(&event) {
            return;
        }
        self.count += 1;
        let full = self.events.len() >= EVENTS_MAX || self.bytes + event.cost() > EVENT_BYTES_MAX;
        let event = match full {
            false => event,
            true if self.events.back().is_some_and(|last| last.watch == -1) => return,
            true => Event {
                watch: -1,
                kind: OVERFLOW,
                cookie: 0,
                name: String::new(),
            },
        };
        self.bytes += event.cost();
        self.events.push_back(event);
    }
}

/// What one user has.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Share {
    pub watchers: usize,
    pub marks: usize,
    pub bytes: usize,
}

/// How a mark is to be set.
#[derive(Clone, Copy, Debug)]
pub(super) struct Wish {
    pub mask: u32,
    pub once: bool,
    /// Keep what the mark asked for before.
    pub add: bool,
    /// There must be none yet.
    pub fresh: bool,
}

/// Why a mark was not set.
pub(super) enum Refused {
    Exists,
    Full,
}

pub(super) struct Table {
    queues: BTreeMap<u64, Queue>,
    marks: BTreeMap<String, Vec<Mark>>,
    shares: BTreeMap<u32, Share>,
    last_watcher: u64,
    last_cookie: u32,
}

pub(super) static TABLE: Lock<Table> = Lock::new(
    "file watches",
    Table {
        queues: BTreeMap::new(),
        marks: BTreeMap::new(),
        shares: BTreeMap::new(),
        last_watcher: 0,
        last_cookie: 0,
    },
);

/// How many names have marks.
static MARKED: AtomicUsize = AtomicUsize::new(0);

/// Whether anybody watches anything.
pub(super) fn active() -> bool {
    MARKED.load(Ordering::Relaxed) != 0
}

impl Table {
    /// A new watcher of `uid`'s, made by `make` from its number; `None` when
    /// the user has all it may.
    pub fn open(
        &mut self,
        uid: u32,
        make: impl FnOnce(u64) -> Arc<Watcher>,
    ) -> Option<Arc<Watcher>> {
        let share = self.shares.entry(uid).or_default();
        if share.watchers >= INSTANCES_MAX {
            return None;
        }
        share.watchers += 1;
        self.last_watcher += 1;
        let watcher = make(self.last_watcher);
        let queue = Queue {
            object: Arc::downgrade(&watcher),
            uid,
            marks: BTreeMap::new(),
            last: 0,
            events: VecDeque::new(),
            bytes: 0,
            count: 0,
        };
        self.queues.insert(self.last_watcher, queue);
        Some(watcher)
    }

    /// Set a mark of `watcher` on `key`. One it has there keeps its number.
    /// Whether it is new goes with the number.
    pub fn mark(&mut self, watcher: u64, key: &str, wish: Wish) -> Result<(i32, bool), Refused> {
        let marks = self.marks.get_mut(key);
        let held = marks.and_then(|marks| marks.iter_mut().find(|mark| mark.watcher == watcher));
        if let Some(held) = held {
            if wish.fresh {
                return Err(Refused::Exists);
            }
            held.mask = wish.mask | if wish.add { held.mask } else { 0 };
            held.once = wish.once || (wish.add && held.once);
            return Ok((held.watch, false));
        }
        let queue = self.queues.get_mut(&watcher).ok_or(Refused::Full)?;
        let share = self.shares.entry(queue.uid).or_default();
        let cost = key.len() + MARK_COST;
        if share.marks >= WATCHES_MAX || share.bytes + cost > WATCH_BYTES_MAX {
            return Err(Refused::Full);
        }
        // Numbers are not used again, so a late event names no other mark.
        queue.last = queue.last.checked_add(1).ok_or(Refused::Full)?;
        let watch = queue.last;
        queue.marks.insert(watch, String::from(key));
        share.marks += 1;
        share.bytes += cost;
        self.marks.entry(String::from(key)).or_default().push(Mark {
            watcher,
            watch,
            mask: wish.mask,
            once: wish.once,
            cost,
        });
        self.count_marked();
        Ok((watch, true))
    }

    /// Take the mark `watch` of `watcher` away, and tell it so.
    pub fn remove(&mut self, watcher: u64, watch: i32) -> bool {
        let taken = self.forget(watcher, watch);
        if let Some(queue) = self.queues.get_mut(&watcher).filter(|_| taken) {
            queue.push(ignored(watch));
        }
        taken
    }

    /// Take the mark `watch` of `watcher` away.
    pub fn forget(&mut self, watcher: u64, watch: i32) -> bool {
        let Some(queue) = self.queues.get_mut(&watcher) else {
            return false;
        };
        let Some(key) = queue.marks.remove(&watch) else {
            return false;
        };
        let uid = queue.uid;
        self.unmark(uid, &key, watcher, watch);
        true
    }

    /// The index's half of a mark's end.
    fn unmark(&mut self, uid: u32, key: &str, watcher: u64, watch: i32) {
        let Some(marks) = self.marks.get_mut(key) else {
            return;
        };
        let at = marks
            .iter()
            .position(|mark| mark.watcher == watcher && mark.watch == watch);
        if let Some(at) = at {
            let cost = marks.remove(at).cost;
            if marks.is_empty() {
                self.marks.remove(key);
            }
            self.give_back(uid, cost);
        }
        self.count_marked();
    }

    fn give_back(&mut self, uid: u32, cost: usize) {
        if let Some(share) = self.shares.get_mut(&uid) {
            share.marks -= 1;
            share.bytes -= cost;
        }
    }

    fn count_marked(&self) {
        MARKED.store(self.marks.len(), Ordering::Relaxed);
    }

    pub fn next_cookie(&mut self) -> u32 {
        // 0 says that there is no other half.
        self.last_cookie = self.last_cookie.checked_add(1).unwrap_or(1);
        self.last_cookie
    }

    /// Whether anybody has a mark on `key` or on `parent`.
    pub fn listens(&self, key: &str, parent: Option<&str>) -> bool {
        self.marks.contains_key(key) || parent.is_some_and(|dir| self.marks.contains_key(dir))
    }

    /// Tell those with a mark on `key` that asked for `kind`. Who is to be
    /// woken joins `woken`, for when the table is released.
    pub fn post(
        &mut self,
        key: &str,
        kind: u32,
        name: &str,
        cookie: u32,
        woken: &mut Vec<Arc<Watcher>>,
    ) {
        let Some(marks) = self.marks.get(key) else {
            return;
        };
        let mut over = Vec::new();
        for mark in marks {
            if mark.mask & kind & ALL == 0 {
                continue;
            }
            let Some(queue) = self.queues.get_mut(&mark.watcher) else {
                continue;
            };
            queue.push(Event {
                watch: mark.watch,
                kind,
                cookie,
                name: String::from(name),
            });
            woken.extend(queue.object.upgrade());
            if mark.once {
                over.push((mark.watcher, mark.watch));
            }
        }
        for (watcher, watch) in over {
            self.remove(watcher, watch);
        }
    }

    /// The name `key` is no more, for the reason `kind`: its marks are told,
    /// if they asked or it is one that is always told, and end.
    pub fn end(&mut self, key: &str, kind: u32, woken: &mut Vec<Arc<Watcher>>) {
        let Some(marks) = self.marks.remove(key) else {
            return;
        };
        for mark in marks {
            let Some(queue) = self.queues.get_mut(&mark.watcher) else {
                continue;
            };
            if kind == UNMOUNT || mark.mask & kind & DELETE_SELF != 0 {
                queue.push(Event {
                    watch: mark.watch,
                    kind,
                    cookie: 0,
                    name: String::new(),
                });
            }
            queue.push(ignored(mark.watch));
            queue.marks.remove(&mark.watch);
            woken.extend(queue.object.upgrade());
            let uid = queue.uid;
            self.give_back(uid, mark.cost);
        }
        self.count_marked();
    }

    /// The oldest events of `watcher`, as long as `fits` takes them, and
    /// whether there were any.
    pub fn take(
        &mut self,
        watcher: u64,
        mut fits: impl FnMut(&Event) -> bool,
    ) -> (Vec<Event>, bool) {
        let mut taken = Vec::new();
        let Some(queue) = self.queues.get_mut(&watcher) else {
            return (taken, false);
        };
        let any = !queue.events.is_empty();
        while let Some(event) = queue.events.pop_front_if(|event| fits(event)) {
            queue.bytes -= event.cost();
            taken.push(event);
        }
        (taken, any)
    }

    /// The events `watcher` has waiting, each given to `each`, and how many
    /// there have been.
    pub fn look(&self, watcher: u64, each: impl FnMut(&Event)) -> u64 {
        let queue = self.queues.get(&watcher);
        queue.map_or(0, |queue| {
            queue.events.iter().for_each(each);
            queue.count
        })
    }

    /// Whether events wait, and how many there have been.
    pub fn ready(&self, watcher: u64) -> (bool, u64) {
        let queue = self.queues.get(&watcher);
        queue.map_or((false, 0), |queue| (!queue.events.is_empty(), queue.count))
    }
}

fn ignored(watch: i32) -> Event {
    Event {
        watch,
        kind: IGNORED,
        cookie: 0,
        name: String::new(),
    }
}

/// What `uid` has, and how many names are marked in all.
#[cfg(lazyos_tests)]
pub fn usage(uid: u32) -> (Share, usize) {
    let table = TABLE.lock();
    let share = table.shares.get(&uid).copied().unwrap_or_default();
    (share, table.marks.len())
}
