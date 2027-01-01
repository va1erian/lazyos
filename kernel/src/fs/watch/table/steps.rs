//! What is done to many marks at once: a watcher's end, a directory's new name,
//! an unmount. Each goes in steps, with the table released in between.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ops::{Bound, ControlFlow};

use super::super::{split, wake, Watcher};
use super::{ignored, Mark, Queue, Share, Table, MARK_COST, TABLE, WATCH_BYTES_MAX};
use crate::fs::hidden;
use crate::fs::vfs::PATH_MAX;
use crate::latency::window::poll_point;

/// About the most marks dealt with in one hold of the table: a user has
/// thousands, and interrupts are off meanwhile.
const AT_ONCE: usize = 64;

impl Table {
    /// The watcher is going: some of its marks end, and once none is left it
    /// is gone itself. What it still had to be told is for the caller to drop,
    /// with the table released.
    fn close_some(&mut self, watcher: u64) -> ControlFlow<Option<Queue>> {
        let Some(queue) = self.queues.get_mut(&watcher) else {
            return ControlFlow::Break(None);
        };
        let uid = queue.uid;
        for _ in 0..AT_ONCE {
            let queue = self.queues.get_mut(&watcher);
            let Some((watch, key)) = queue.and_then(|queue| queue.marks.pop_first()) else {
                return ControlFlow::Break(self.closed(watcher));
            };
            self.unmark(uid, &key, watcher, watch);
        }
        ControlFlow::Continue(())
    }

    fn closed(&mut self, watcher: u64) -> Option<Queue> {
        let queue = self.queues.remove(&watcher)?;
        if let Some(share) = self.shares.get_mut(&queue.uid) {
            share.watchers -= 1;
            if *share == Share::default() {
                self.shares.remove(&queue.uid);
            }
        }
        Some(queue)
    }

    /// The marked names at `prefix` and below it, or some of them: until
    /// [`AT_ONCE`] marks are on them.
    fn at_or_below(&self, prefix: &str) -> Vec<String> {
        let below = alloc::format!("{}/", prefix.trim_end_matches('/'));
        let from = (Bound::Included(below.as_str()), Bound::Unbounded);
        let itself = self.marks.get_key_value(prefix);
        let inside = self
            .marks
            .range::<str, _>(from)
            .take_while(|(key, _)| key.starts_with(&below))
            .filter(|(key, _)| *key != prefix);
        let mut count = 0;
        let mut room = |marks: &Vec<Mark>| {
            let before = count;
            count += marks.len();
            before < AT_ONCE
        };
        itself
            .into_iter()
            .chain(inside)
            .take_while(|(_, marks)| room(marks))
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// The name `from` is `to` now: some of the marks at it and below it go
    /// along. Whether there may be more.
    fn retarget_some(&mut self, from: &str, to: &str, woken: &mut Vec<Arc<Watcher>>) -> bool {
        // Parked under a hidden name, a file costs what it did: no name its user
        // gave it, and it may get its own back.
        let parked = split(to).is_some_and(|(_, name)| hidden::is_reserved(name));
        let keys = self.at_or_below(from);
        for key in &keys {
            let moved = alloc::format!("{to}{}", &key[from.len()..]);
            let mut kept = Vec::new();
            for mut mark in self.marks.remove(key).unwrap_or_default() {
                let cost = match parked {
                    true => mark.cost,
                    false => moved.len() + MARK_COST,
                };
                if self.follow(&mut mark, &moved, cost, woken) {
                    kept.push(mark);
                }
            }
            if !kept.is_empty() {
                self.marks.entry(moved).or_default().extend(kept);
            }
        }
        self.count_marked();
        !keys.is_empty()
    }

    /// `mark` is on the name `moved` now, and costs `cost`. If its
    /// user may have no more, or nobody could ask for so long a name, it ends.
    fn follow(
        &mut self,
        mark: &mut Mark,
        moved: &str,
        cost: usize,
        woken: &mut Vec<Arc<Watcher>>,
    ) -> bool {
        let Some(queue) = self.queues.get_mut(&mark.watcher) else {
            return false;
        };
        let share = self.shares.entry(queue.uid).or_default();
        let bytes = share.bytes - mark.cost + cost;
        if cost > mark.cost && (bytes > WATCH_BYTES_MAX || moved.len() >= PATH_MAX) {
            queue.push(ignored(mark.watch));
            queue.marks.remove(&mark.watch);
            woken.extend(queue.object.upgrade());
            let uid = queue.uid;
            self.give_back(uid, mark.cost);
            return false;
        }
        share.bytes = bytes;
        mark.cost = cost;
        queue.marks.insert(mark.watch, String::from(moved));
        true
    }

    /// The names at `point` and below it are no more, for the reason `kind`:
    /// some of their marks end. Whether there may be more.
    fn end_some(&mut self, point: &str, kind: u32, woken: &mut Vec<Arc<Watcher>>) -> bool {
        let keys = self.at_or_below(point);
        for key in &keys {
            self.end(key, kind, woken);
        }
        !keys.is_empty()
    }
}

/// Do `some` of a long work on the table until it says there is no more,
/// releasing the table and waking who was told in between.
fn in_steps(mut some: impl FnMut(&mut Table, &mut Vec<Arc<Watcher>>) -> bool) {
    loop {
        let mut woken = Vec::new();
        let more = some(&mut TABLE.lock(), &mut woken);
        wake(woken);
        if !more {
            return;
        }
        poll_point();
    }
}

/// The name `from` is `to` now: the marks at it and below it go along. The
/// caller holds the names of the filesystem, so none is added meanwhile.
pub(in crate::fs::watch) fn retarget(from: &str, to: &str) {
    in_steps(|table, woken| table.retarget_some(from, to, woken));
}

/// What was at `point` and below it is gone, and its marks end: with
/// [`UNMOUNT`](super::super::UNMOUNT) if `kind` is that.
pub(in crate::fs::watch) fn ended(point: &str, kind: u32) {
    in_steps(|table, woken| table.end_some(point, kind, woken));
}

/// `watcher` is going, and its marks with it.
pub(in crate::fs::watch) fn close(watcher: u64) {
    loop {
        let step = TABLE.lock().close_some(watcher);
        if let ControlFlow::Break(queue) = step {
            drop(queue);
            return;
        }
        poll_point();
    }
}
