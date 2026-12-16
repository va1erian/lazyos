//! Parking a thread on its follows beside its own endpoints: one wait set
//! for the wait, made and closed around it.
//!
//! The set is not kept between waits: the follows and the caller's
//! endpoints change between two of them, and an item whose source closed
//! reports `HANGUP` at every wait until it is removed. Made afresh, it
//! always names the live handles; a wait is the start of a sleep, so its
//! few syscalls cost nothing a user could see.

use lazyos_sys::msg::{self, Ready, Source};
use lazyos_sys::time;

use super::HUB;
use crate::sys;

/// Park until one of `endpoints` has a message, a follow of this thread has
/// events, or the tick `deadline` passes; the endpoints found ready. A hub
/// that owes a read does not park; one that waits to ask a lost broker
/// again, or to send a refused kick again, wakes for it. The caller reads
/// its follows after the wait, whatever woke it.
pub fn wait(endpoints: &[u64], deadline: u64) -> Vec<u64> {
    let state = HUB.with(|hub| {
        hub.try_borrow().ok().map(|core| {
            (
                core.notifies(),
                core.owes(),
                core.retry_at(),
                core.kick_owed(),
            )
        })
    });
    let (notifies, owes, retry_at, kick_owed) = state.unwrap_or_default();
    if owes {
        return Vec::new();
    }
    let now = sys::clock_ticks();
    let soon = now.saturating_add(1);
    let mut deadline = deadline.max(now);
    if let Some(retry) = retry_at {
        deadline = deadline.min(retry.max(soon));
    }
    if kick_owed {
        deadline = deadline.min(soon);
    }
    let ready = park(endpoints, &notifies, deadline);
    let woken: Vec<u64> = notifies
        .iter()
        .enumerate()
        .filter(|(index, _)| ready.contains(&(endpoints.len() + index)))
        .map(|(_, notify)| *notify)
        .collect();
    if !woken.is_empty() {
        HUB.with(|hub| {
            if let Ok(mut core) = hub.try_borrow_mut() {
                core.woke(&woken);
            }
        });
    }
    ready
        .iter()
        .filter_map(|index| endpoints.get(*index).copied())
        .collect()
}

/// One wait on a set of `endpoints` then `notifies` (tokens are positions
/// in that order); the positions found ready. Nothing to wait on is a
/// sleep; a set the kernel refuses is a one-tick sleep, so a caller in a
/// loop goes on at the tick rate instead of spinning.
fn park(endpoints: &[u64], notifies: &[u64], deadline: u64) -> Vec<usize> {
    let now = sys::clock_ticks();
    if endpoints.is_empty() && notifies.is_empty() {
        sys::sleep_millis(deadline.saturating_sub(now) * 10);
        return Vec::new();
    }
    let Ok(set) = msg::waitset_create() else {
        sys::sleep_millis(10);
        return Vec::new();
    };
    let sources = endpoints
        .iter()
        .map(|handle| Source::Endpoint(*handle))
        .chain(notifies.iter().map(|handle| Source::Notify(*handle)));
    for (token, source) in sources.enumerate() {
        // A handle closed under us is left out: it can wake nobody.
        let _ = msg::waitset_add(set, source, token as u64, msg::READABLE);
    }
    let mut ready = vec![Ready::default(); endpoints.len() + notifies.len()];
    let until = time::monotonic_ns()
        .saturating_add(deadline.saturating_sub(now).saturating_mul(time::TICK_NS));
    let count = msg::waitset_wait(set, &mut ready, Some(until)).unwrap_or(0);
    let _ = msg::close_handle(set);
    ready
        .iter()
        .take(count)
        .map(|item| item.token as usize)
        .collect()
}
