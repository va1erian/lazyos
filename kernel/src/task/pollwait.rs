//! Keyed `poll`/`select`/`epoll` wakeups (docs/performance-plan.md P6.5,
//! issue #1047 E2).
//!
//! Every `poll`, `select` and `epoll` waiter parks on the one `wait::POLL`
//! queue. Before this, any event woke all of them, and each rescanned its
//! descriptors only to park again (a thundering herd). Now a scan records
//! which objects it looked at (its *interest*: the keys of each pipe, socket
//! pair, pseudo-terminal, endpoint, eventfd, unix listener and inet socket,
//! see `Fd::poll_keys`; `epoll_wait` adds its own instance's key for
//! `epoll_ctl`), and an event on an object wakes only the waiters interested
//! in it ([`notify_poll_key`]).
//!
//! The rule that keeps this safe is that a waiter's interest can only narrow
//! its wakeups when it is complete:
//!
//! * a descriptor kind without a key (an epoll descriptor, the terminal,
//!   files) marks the interest *all*, and a full key list does too;
//! * notifications from objects without keys stay [`super::notify_poll`],
//!   which wakes everyone.
//!
//! The scan, the recording and the park all run in one syscall with
//! interrupts off on this single CPU, so no event can fall between a scan
//! that saw nothing ready and the park.

use spin::Mutex;

use super::{current, wait, WakeReason, MAX_TASKS};

/// The objects one descriptor's readiness follows (`Fd::poll_keys`): up to
/// three keys, `0` for an unused one (a connected inet socket follows itself
/// and its pair's two pipes).
pub type PollKeys = [u64; 3];

/// Keys one waiter records before it falls back to "all".
const MAX_KEYS: usize = 16;

/// What one task's last scan looked at.
#[derive(Clone, Copy)]
struct Interest {
    /// Recording: set by [`scan_begin`] (every waiter on the poll queue
    /// scans first, so a stale interest is reset before it is used).
    active: bool,
    /// The scan met something without a key, or more than [`MAX_KEYS`].
    all: bool,
    len: usize,
    keys: [u64; MAX_KEYS],
}

impl Interest {
    const NONE: Interest = Interest {
        active: false,
        all: true,
        len: 0,
        keys: [0; MAX_KEYS],
    };

    /// Whether an event on `key` concerns this waiter.
    fn wants(&self, key: u64) -> bool {
        !self.active || self.all || self.keys[..self.len].contains(&key)
    }
}

static INTEREST: Mutex<[Interest; MAX_TASKS]> = Mutex::new([Interest::NONE; MAX_TASKS]);

/// The current task starts a scan whose interest [`wait_keyed_ns`] will use.
pub fn scan_begin() {
    if let Some(interest) = INTEREST.lock().get_mut(current()) {
        *interest = Interest {
            active: true,
            all: false,
            ..Interest::NONE
        };
    }
}

/// The scan looked at an object with these keys (`None`: a kind without
/// keys, which makes the interest "all").
pub fn note(keys: Option<PollKeys>) {
    let mut table = INTEREST.lock();
    let Some(interest) = table.get_mut(current()) else {
        return;
    };
    if !interest.active || interest.all {
        return;
    }
    let Some(keys) = keys else {
        interest.all = true;
        return;
    };
    for key in keys.into_iter().filter(|&key| key != 0) {
        if interest.keys[..interest.len].contains(&key) {
            continue;
        }
        if interest.len == MAX_KEYS {
            interest.all = true;
            return;
        }
        interest.keys[interest.len] = key;
        interest.len += 1;
    }
}

/// Park on the poll queue until an event the last scan's interest covers, or
/// `deadline` (monotonic ns). For `poll`, `select` and `epoll_wait`, right
/// after a [`scan_begin`] scan that found nothing ready.
pub fn wait_keyed_ns(deadline: Option<u64>) -> WakeReason {
    wait::POLL.wait_ns(current(), deadline)
}

/// An event on the object `key` (see [`PollKeys`]): wake the poll waiters
/// whose interest covers it.
pub fn notify_poll_key(key: u64) {
    wait::POLL.notify_matching(|slot| {
        INTEREST
            .lock()
            .get(slot)
            .is_none_or(|interest| interest.wants(key))
    });
    // A Messenger wait set with a descriptor item (the desktop Terminal on
    // its pty master) records no keys: every pipe or pty event reaches it,
    // as every unkeyed `notify_poll` does.
    crate::ipc::waitset::fd_changed();
}

/// Test hook: record `keys` in the current task's interest, as `fd_poll`
/// does for a descriptor during a scan.
#[cfg(lazyos_tests)]
pub fn note_for_test(keys: Option<PollKeys>) {
    note(keys);
}

/// Test hook: whether `slot`'s recorded interest covers `key`.
#[cfg(lazyos_tests)]
pub fn wants(slot: usize, key: u64) -> bool {
    INTEREST
        .lock()
        .get(slot)
        .is_none_or(|interest| interest.wants(key))
}

/// Forget a dead task's recorded poll interest (task teardown): its wait loop
/// never ran to reset it, and the slot may be reused.
pub fn forget_task(slot: usize) {
    if let Some(interest) = INTEREST.lock().get_mut(slot) {
        *interest = Interest::NONE;
    }
}
