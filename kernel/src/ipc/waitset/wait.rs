//! Parking on a wait set: re-check what is listed, report what is ready,
//! park when nothing is.
//!
//! One pass: snapshot the ready list (tokens, sources, mark counts) under
//! the set lock; check each source with the lock released (a check takes
//! the source's lock); retake the lock, drop the tokens whose source was not
//! ready *and* that nobody marked since the snapshot, and either report or
//! register as a waiter and park. A mark between the snapshot and the park
//! re-lists its token and takes the waiter list, so the park that follows
//! finds itself already woken (or the list non-empty) and goes round again.

use alloc::vec::Vec;

use super::{check, set_mut, Error, Source, SETS};
use crate::ipc::channels;
use crate::task::{self, WakeReason};

/// What a wait reports: one ready item.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ready {
    pub token: u64,
    pub events: u32,
}

/// Why a wait ended without anything ready.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WaitError {
    /// The set is gone (closed under the waiter) or not a set.
    Gone,
    /// The deadline passed.
    TimedOut,
    /// A fatal signal, or a deliverable one for a Linux task.
    Interrupted,
}

impl From<Error> for WaitError {
    fn from(_: Error) -> WaitError {
        WaitError::Gone
    }
}

/// Park on set `id` until an item is ready or `deadline` (absolute monotonic
/// nanoseconds; `None`: never) passes; up to `max` ready items, oldest
/// listed first. `calls` is the waiting task's own call-completion object,
/// when it is an item: its pending calls' deadlines bound the park, and the
/// due ones are expired (as `await_reply` would) so the doorbell reports
/// them.
pub fn wait(id: u64, max: usize, deadline: Option<u64>) -> Result<Vec<Ready>, WaitError> {
    let me = task::current();
    let max = max.max(1);
    loop {
        let candidates = snapshot(id)?;
        let mut ready = Vec::new();
        let mut idle = Vec::new();
        for (token, source, interest, marks) in candidates {
            let events = check::readiness(source, interest);
            if events != 0 {
                if ready.len() < max {
                    ready.push(Ready { token, events });
                }
            } else {
                idle.push((token, marks));
            }
        }
        let Settled { calls, parked } = settle(id, &idle, &ready, me)?;
        if !ready.is_empty() {
            return Ok(ready);
        }
        if !parked {
            // A token was marked since the snapshot: check it.
            continue;
        }
        if deadline.is_some_and(|d| d <= crate::arch::time::monotonic_ns()) {
            // A deadline already past only looks: no park (which would last
            // until the next tick's sweep).
            unregister(id, me);
            if calls.is_some() {
                channels::completion::expire_due_calls(me);
            }
            if !listed(id)? {
                return Err(WaitError::TimedOut);
            }
            continue;
        }
        // Calls whose deadline passes must still end: they bound the park.
        let call_bound = calls.and_then(|_| channels::completion::caller_deadline_ns(me));
        let park_until = earlier(deadline, call_bound);
        let reason = channels::park_ns(me, park_until);
        unregister(id, me);
        match reason {
            WakeReason::TimedOut => {
                if calls.is_some() {
                    // Records each due call's end, which signals the
                    // completion object and lists its token.
                    channels::completion::expire_due_calls(me);
                }
                let due = deadline.is_some_and(|d| d <= crate::arch::time::monotonic_ns());
                if due && !listed(id)? {
                    return Err(WaitError::TimedOut);
                }
            }
            WakeReason::Interrupted if task::signal::wait_interrupted(me) => {
                return Err(WaitError::Interrupted);
            }
            _ => {}
        }
    }
}

/// The listed tokens with their sources, interests and mark counts.
fn snapshot(id: u64) -> Result<Vec<(u64, Source, u32, u32)>, WaitError> {
    let mut slots = SETS.lock();
    let set = set_mut(&mut slots, id).ok_or(WaitError::Gone)?;
    Ok(set
        .ready
        .iter()
        .filter_map(|token| {
            let item = set.items.get(token)?;
            Some((*token, item.source, item.interest, item.marks))
        })
        .collect())
}

/// What [`settle`] found.
struct Settled {
    /// `me`'s call-completion object, when the set holds it.
    calls: Option<u64>,
    /// Nothing was ready or listed: `me` is registered as a waiter.
    parked: bool,
}

/// Drop the idle tokens nobody marked since the snapshot; rotate the reported
/// ones to the back (so a long list is served in turn); with nothing ready
/// and nothing listed any more, register `me` as a waiter.
fn settle(id: u64, idle: &[(u64, u32)], ready: &[Ready], me: usize) -> Result<Settled, WaitError> {
    let calls = super::kernel::calls_object(me);
    let mut slots = SETS.lock();
    let set = set_mut(&mut slots, id).ok_or(WaitError::Gone)?;
    // One pass over the ready list for both changes (it may hold every item,
    // and this runs with interrupts off): unlist the idle tokens, and move
    // the reported ones to the back so a long list is served in turn.
    let mut unlisted = false;
    for &(token, marks) in idle {
        if let Some(item) = set.items.get_mut(&token) {
            if item.marks == marks && item.listed {
                item.listed = false;
                unlisted = true;
            }
        }
    }
    if unlisted || !ready.is_empty() {
        let mut reported: Vec<u64> = ready.iter().map(|r| r.token).collect();
        reported.sort_unstable();
        let items = &set.items;
        let mut back = Vec::with_capacity(reported.len());
        set.ready.retain(|token| {
            if reported.binary_search(token).is_ok() {
                back.push(*token);
                return false;
            }
            items.get(token).is_some_and(|item| item.listed)
        });
        set.ready.extend(back);
    }
    let has_calls = calls.filter(|object| {
        set.items
            .values()
            .any(|item| item.source == Source::Notify(*object))
    });
    let parked = ready.is_empty() && set.ready.is_empty();
    if parked && !set.waiters.contains(&me) {
        set.waiters.push(me);
    }
    Ok(Settled {
        calls: has_calls,
        parked,
    })
}

/// Withdraw `me` from the set's waiters (the park ended).
fn unregister(id: u64, me: usize) {
    let mut slots = SETS.lock();
    if let Some(set) = set_mut(&mut slots, id) {
        set.waiters.retain(|waiter| *waiter != me);
    }
}

/// Whether the set has listed tokens (after a timed-out park).
fn listed(id: u64) -> Result<bool, WaitError> {
    let mut slots = SETS.lock();
    let set = set_mut(&mut slots, id).ok_or(WaitError::Gone)?;
    Ok(!set.ready.is_empty())
}

/// The earlier of two optional deadlines (`None` is "never").
fn earlier(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, None) => a,
        (None, b) => b,
    }
}
