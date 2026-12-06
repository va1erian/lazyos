//! The compositor's delivery backlog: shell events are never dropped silently.
//!
//! `inputd` sends pointer events, button edges, hotkeys and session and grab
//! notices to the compositor's channel, which holds at most 64 messages. A
//! compositor that stalls for a moment (a slow compose, a blocking animation)
//! fills it within 64 ms of a 1000 Hz mouse, and what did not fit used to be
//! lost: a click (press and release) could vanish, and a lost
//! `SessionOpened`/`SessionClosed`/`GrabChanged` sent keys down the wrong path.
//!
//! A [`ShellOutbox`] keeps what did not fit, in order, with two merges that
//! keep it short without losing meaning:
//!
//! * a [`Kind::Motion`] event (a pointer move with the buttons unchanged and
//!   no wheel) replaces a motion event at the tail: the pointer state it
//!   carries is absolute, so only the newest position matters. It never
//!   overtakes an edge, so the compositor sees each press and release at the
//!   position it happened.
//! * a [`Kind::Note`] (an activity note with no payload) is not queued again
//!   while the same note still waits.
//!
//! Everything else ([`Kind::Ordered`]) queues in order. The backlog is bounded
//! ([`SHELL_CAPACITY`]); past that the compositor is not draining at all, and
//! new events are refused. The caller traces the first loss of an episode
//! and, once the backlog drains, its total ([`ShellOutbox::take_drained`]),
//! so a long stall costs two lines, not one per refused move.
//!
//! Generic over the queued item so the policy is host-tested without
//! Messenger; `inputd` queues `(method, body)` pairs tagged by method.

use alloc::collections::VecDeque;

use crate::outbox::Sent;

/// Events the compositor may have waiting before new ones are refused.
pub const SHELL_CAPACITY: usize = 256;

/// How an event may merge with what is already waiting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An absolute pointer position with nothing else in it: replaces a
    /// motion event at the tail.
    Motion,
    /// A note whose only meaning is that it happened: dropped while the same
    /// note (same tag) still waits.
    Note,
    /// Everything else: queued in order.
    Ordered,
}

/// What [`ShellOutbox::push`] did with an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPushed {
    /// Queued behind the backlog.
    Queued,
    /// Merged into an event already waiting (a newer position, or the same
    /// note): nothing more is waiting than before.
    Merged,
    /// The backlog is full: the item was discarded; `lost` items were
    /// discarded since the backlog last drained.
    Dropped { lost: usize },
}

/// The compositor's pending events.
#[derive(Debug)]
pub struct ShellOutbox<T> {
    pending: VecDeque<(Kind, u32, T)>,
    /// Items refused since the backlog last drained.
    lost: usize,
    /// Most items waiting at once since the backlog last drained.
    peak: usize,
}

impl<T> Default for ShellOutbox<T> {
    fn default() -> Self {
        ShellOutbox::new()
    }
}

impl<T> ShellOutbox<T> {
    pub const fn new() -> Self {
        ShellOutbox {
            pending: VecDeque::new(),
            lost: 0,
            peak: 0,
        }
    }

    /// Nothing waiting: a new event may go straight out.
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Items waiting.
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Most items waiting at once since the backlog last drained.
    pub fn peak(&self) -> usize {
        self.peak
    }

    /// Once the backlog is empty: the episode that just ended, as `(lost,
    /// peak)`, and a fresh start for the next. `None` while items still wait
    /// or when nothing waited since the last call.
    pub fn take_drained(&mut self) -> Option<(usize, usize)> {
        if !self.pending.is_empty() || (self.peak == 0 && self.lost == 0) {
            return None;
        }
        let episode = (self.lost, self.peak);
        self.lost = 0;
        self.peak = 0;
        Some(episode)
    }

    /// Queue `item` (of `kind`, tagged `tag`) behind the backlog, merging it
    /// as [`Kind`] allows, or refuse it when the backlog is full.
    pub fn push(&mut self, kind: Kind, tag: u32, item: T) -> ShellPushed {
        match kind {
            Kind::Motion => {
                if let Some(last) = self
                    .pending
                    .back_mut()
                    .filter(|last| last.0 == Kind::Motion)
                {
                    *last = (kind, tag, item);
                    return ShellPushed::Merged;
                }
            }
            Kind::Note => {
                if self.pending.iter().any(|p| p.0 == Kind::Note && p.1 == tag) {
                    return ShellPushed::Merged;
                }
            }
            Kind::Ordered => {}
        }
        if self.pending.len() >= SHELL_CAPACITY {
            self.lost = self.lost.saturating_add(1);
            return ShellPushed::Dropped { lost: self.lost };
        }
        self.pending.push_back((kind, tag, item));
        self.peak = self.peak.max(self.pending.len());
        ShellPushed::Queued
    }

    /// Hand waiting items to `send` in order until it reports `Full` or
    /// `Gone`, or the backlog is empty. Returns the first non-`Ok` result
    /// (`Ok` when everything went out). The item that did not fit stays
    /// first.
    pub fn flush(&mut self, mut send: impl FnMut(&T) -> Sent) -> Sent {
        while let Some(item) = self.pending.front() {
            match send(&item.2) {
                Sent::Ok => {
                    self.pending.pop_front();
                }
                other => return other,
            }
        }
        Sent::Ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    const MOVE: u32 = 1;
    const ACTIVITY: u32 = 2;
    const SESSION: u32 = 3;

    fn drain(outbox: &mut ShellOutbox<u32>) -> Vec<u32> {
        let mut out = Vec::new();
        assert_eq!(
            outbox.flush(|item| {
                out.push(*item);
                Sent::Ok
            }),
            Sent::Ok
        );
        out
    }

    #[test]
    fn motion_replaces_motion_at_the_tail_but_never_overtakes_an_edge() {
        let mut outbox = ShellOutbox::new();
        assert_eq!(outbox.push(Kind::Motion, MOVE, 10), ShellPushed::Queued);
        assert_eq!(outbox.push(Kind::Motion, MOVE, 11), ShellPushed::Merged);
        // A press (buttons changed) queues in order.
        assert_eq!(outbox.push(Kind::Ordered, MOVE, 20), ShellPushed::Queued);
        // The move after it does not merge into the move before the press.
        assert_eq!(outbox.push(Kind::Motion, MOVE, 12), ShellPushed::Queued);
        assert_eq!(outbox.push(Kind::Motion, MOVE, 13), ShellPushed::Merged);
        assert_eq!(outbox.push(Kind::Ordered, MOVE, 21), ShellPushed::Queued);
        assert_eq!(drain(&mut outbox), [11, 20, 13, 21]);
        assert!(outbox.is_empty());
    }

    #[test]
    fn a_note_waits_once_and_notices_queue_in_order() {
        let mut outbox = ShellOutbox::new();
        assert_eq!(outbox.push(Kind::Note, ACTIVITY, 1), ShellPushed::Queued);
        assert_eq!(outbox.push(Kind::Ordered, SESSION, 2), ShellPushed::Queued);
        assert_eq!(outbox.push(Kind::Note, ACTIVITY, 3), ShellPushed::Merged);
        assert_eq!(outbox.push(Kind::Ordered, SESSION, 4), ShellPushed::Queued);
        assert_eq!(drain(&mut outbox), [1, 2, 4]);
        // Once it went out, the same note queues again.
        assert_eq!(outbox.push(Kind::Note, ACTIVITY, 5), ShellPushed::Queued);
    }

    #[test]
    fn a_full_channel_keeps_the_rest_first() {
        let mut outbox = ShellOutbox::new();
        for n in 0..4 {
            outbox.push(Kind::Ordered, SESSION, n);
        }
        let mut room = 2;
        let result = outbox.flush(|_| {
            if room == 0 {
                return Sent::Full;
            }
            room -= 1;
            Sent::Ok
        });
        assert_eq!(result, Sent::Full);
        assert_eq!(outbox.len(), 2);
        assert_eq!(drain(&mut outbox), [2, 3]);
        assert_eq!(outbox.flush(|_| Sent::Gone), Sent::Ok);
        outbox.push(Kind::Ordered, SESSION, 9);
        assert_eq!(outbox.flush(|_| Sent::Gone), Sent::Gone);
        assert_eq!(outbox.len(), 1);
    }

    #[test]
    fn a_stalled_compositor_bounds_the_backlog_and_counts_the_losses() {
        let mut outbox = ShellOutbox::new();
        for n in 0..SHELL_CAPACITY as u32 {
            assert_eq!(outbox.push(Kind::Ordered, SESSION, n), ShellPushed::Queued);
        }
        assert_eq!(outbox.peak(), SHELL_CAPACITY);
        assert_eq!(
            outbox.push(Kind::Ordered, SESSION, 999),
            ShellPushed::Dropped { lost: 1 }
        );
        assert_eq!(
            outbox.push(Kind::Note, ACTIVITY, 999),
            ShellPushed::Dropped { lost: 2 }
        );
        assert_eq!(outbox.take_drained(), None, "still waiting");
        let drained = drain(&mut outbox);
        assert_eq!(drained.len(), SHELL_CAPACITY);
        assert_eq!(drained[0], 0);
        assert_eq!(outbox.take_drained(), Some((2, SHELL_CAPACITY)));
        assert_eq!(outbox.take_drained(), None, "reported once");
        // A drained backlog starts over: the next loss counts from one.
        for n in 0..SHELL_CAPACITY as u32 {
            outbox.push(Kind::Ordered, SESSION, n);
        }
        assert_eq!(
            outbox.push(Kind::Ordered, SESSION, 1),
            ShellPushed::Dropped { lost: 1 }
        );
    }
}
