//! Parking a thread on its follows beside its own sources, in the thread's
//! one wait set ([`crate::park`]).
//!
//! A loop of its own calls [`wait`]; the window loop builds its item list
//! itself and asks the hub through [`hub_park`] and [`hub_woke`], so both
//! take a notification's word on the way back from the park (it stays
//! readable until then) and read the rings it announced into the follows'
//! queues there and then.

use lazyos_sys::time;

use super::{look, HUB};
use crate::park::{self, Item};
use crate::sys;

/// What a park needs from this thread's hub.
#[derive(Debug, Default)]
pub(crate) struct HubPark {
    /// The notifications of every subscribed follow.
    pub notifies: Vec<u64>,
    /// A drain stopped at its batch: read again before parking.
    pub owes: bool,
    /// The tick the hub must look again by (a lost broker to ask again, a
    /// refused kick to send again).
    pub due: Option<u64>,
}

/// The hub's side of a park. A hub that owes a read is read here, so the
/// caller only has to skip its park.
pub(crate) fn hub_park() -> HubPark {
    let state = HUB.with(|hub| {
        hub.try_borrow().ok().map(|core| {
            let now = sys::clock_ticks();
            let soon = now.saturating_add(1);
            let retry = core.retry_at().map(|at| at.max(soon));
            let kick = core.kick_owed().then_some(soon);
            HubPark {
                notifies: core.notifies(),
                owes: core.owes(),
                due: retry.into_iter().chain(kick).min(),
            }
        })
    });
    let state = state.unwrap_or_default();
    if state.owes {
        look();
    }
    state
}

/// After a park: these hub notifications woke it. Takes their words and
/// reads their rings now, so the next park sleeps.
pub(crate) fn hub_woke(notifies: &[u64]) {
    if notifies.is_empty() {
        return;
    }
    HUB.with(|hub| {
        if let Ok(mut core) = hub.try_borrow_mut() {
            core.woke(notifies);
        }
    });
    look();
}

/// Park until one of `endpoints` has a message (or a closed peer), a follow
/// of this thread has events, or the tick `deadline` passes; the endpoints
/// found ready. The follows are read before it returns, whatever woke it.
pub fn wait(endpoints: &[u64], deadline: u64) -> Vec<u64> {
    let hub = hub_park();
    if hub.owes {
        return Vec::new();
    }
    let now = sys::clock_ticks();
    let deadline = hub.due.map_or(deadline, |due| deadline.min(due)).max(now);
    let items: Vec<Item> = endpoints
        .iter()
        .map(|&handle| Item::Endpoint(handle))
        .chain(hub.notifies.iter().map(|&handle| Item::Notify(handle)))
        .collect();
    let until = time::monotonic_ns()
        .saturating_add(deadline.saturating_sub(now).saturating_mul(time::TICK_NS));
    let parked = if items.is_empty() {
        sys::sleep_millis(deadline.saturating_sub(now) * 10);
        park::Parked::default()
    } else {
        park::park(&items, Some(until)).unwrap_or_else(|_| {
            // No set: a one-tick sleep, so a caller in a loop goes on at the
            // tick rate instead of spinning.
            sys::sleep_millis(10);
            park::Parked::default()
        })
    };
    let mut ready = Vec::new();
    let mut woken = Vec::new();
    for woke in parked.woke {
        match woke.item {
            Item::Endpoint(handle) => ready.push(handle),
            Item::Notify(handle) => woken.push(handle),
            Item::Fd(_) => {}
        }
    }
    hub_woke(&woken);
    ready
}
