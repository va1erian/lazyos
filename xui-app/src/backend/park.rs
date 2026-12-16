//! Where a client-mode window loop sleeps between passes: the thread's wait
//! set (`crate::park`), holding every source that can give it work.
//!
//! * each window's compositor endpoint and input-session endpoint;
//! * the endpoints the app watches ([`LazyOSBackend::watch_endpoints`], the
//!   shell's services) and its watched descriptor ([`LazyOSBackend::watch_fd`],
//!   the Terminal's pty): either running the app's beat (`FD_TIMER`);
//! * the notification worker threads signal (`wakeup.rs`);
//! * the kernel's call-completion doorbell (`calls.rs`);
//! * the notifications of the thread's topic follows (`crate::fabric`),
//!   whose rings are read on the way back from the park.
//!
//! The set is kept between parks, so a quiet loop parks with one syscall and
//! a window or follow that comes or goes costs one add or remove.

use std::sync::atomic::Ordering;

use lazyos_sys::msg::{self, Doorbell};

use super::{LazyOSBackend, CLIENT_IDLE_NS};
use crate::park::{self, Item};
use crate::sys;

thread_local! {
    /// Whether this thread has traced a refused item.
    static REFUSAL_TOLD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// How long a park lasts when a source the loop needs could not join the
/// set (it is then polled at this rate).
const REFUSED_PARK_NS: u64 = 10_000_000;

impl LazyOSBackend {
    /// Watch `endpoints` beside the windows: a message on one runs the app's
    /// beat (`FD_TIMER`) at once. Replaces the previous list; an empty one
    /// watches none. The app keeps each one drained, or stops watching it
    /// while it has work queued (a ready endpoint wakes every park).
    pub fn watch_endpoints(&self, endpoints: &[u64]) {
        let mut watched = self.watched_endpoints.borrow_mut();
        watched.clear();
        watched.extend_from_slice(endpoints);
    }

    /// Run the app's beat (`FD_TIMER`) when one of this thread's follows
    /// has events (the shell reads its feeds in its beat). Apps that read
    /// their follows on every pass need not.
    pub fn beat_on_follows(&self, on: bool) {
        self.beat_on_follows.set(on);
    }

    /// Client mode: park until a source has work or the next timer is due
    /// (P3.8). A window with damage still waiting (no free buffer until a
    /// `FrameDone`) is woken by that event.
    pub(super) fn park_client(&self) {
        let hub = crate::fabric::hub_park();
        if hub.owes {
            // The hub read a batch into the follows: hand it over now.
            self.follows_ready();
            return;
        }
        let items = self.park_items(&hub.notifies);
        let deadline = self.park_deadline(hub.due);
        let parked = match park::park(&items, Some(deadline)) {
            Ok(parked) => parked,
            // No set: never spin, go on at a slow tick.
            Err(code) => {
                if !REFUSAL_TOLD.replace(true) {
                    crate::trace::line!(crate::trace::Channel::Ui, "PARK:NOSET errno={code}");
                }
                sys::sleep_millis(10);
                return;
            }
        };
        if !parked.refused.is_empty() {
            self.refused(&parked.refused);
        }
        let mut follows = Vec::new();
        for woke in parked.woke {
            match woke.item {
                Item::Notify(handle) if hub.notifies.contains(&handle) => follows.push(handle),
                Item::Notify(handle) => self.collect(handle),
                Item::Fd(_) if woke.hangup => self.watched_fd.set(None),
                Item::Fd(_) => self.fd_ready.set(true),
                Item::Endpoint(handle) if self.watched_endpoints.borrow().contains(&handle) => {
                    self.fd_ready.set(true)
                }
                Item::Endpoint(handle) if woke.hangup => self.hung_up(handle),
                Item::Endpoint(handle) => self.hung_once.borrow_mut().retain(|&h| h != handle),
            }
        }
        if !follows.is_empty() {
            crate::fabric::hub_woke(&follows);
            self.follows_ready();
        }
    }

    /// Everything the loop waits for.
    fn park_items(&self, follows: &[u64]) -> Vec<Item> {
        let mut items = Vec::new();
        for entry in self.windows.borrow().values() {
            let Some(surface) = entry.client.as_ref() else {
                continue;
            };
            items.push(Item::Endpoint(surface.events));
            if let Some(session) = surface.input {
                items.push(Item::Endpoint(session.events));
            }
        }
        items.extend(
            self.watched_endpoints
                .borrow()
                .iter()
                .map(|&h| Item::Endpoint(h)),
        );
        if let Some(fd) = self.watched_fd.get().and_then(|fd| u32::try_from(fd).ok()) {
            items.push(Item::Fd(fd));
        }
        // Only a doorbell a waker was handed out for: nobody signals another.
        if let Some(Some(wakeup)) = self.wakeup.get() {
            items.push(Item::Notify(wakeup.notify()));
        }
        if super::calls::in_flight() {
            if let Some(calls) = self.calls_bell() {
                items.push(Item::Notify(calls));
            }
        }
        items.extend(follows.iter().map(|&handle| Item::Notify(handle)));
        items
    }

    /// The park's deadline (absolute `monotonic_ns`): the next timer, damage
    /// the pacer holds for its slot, the hub's next look, or the idle cap.
    fn park_deadline(&self, hub_due: Option<u64>) -> u64 {
        let now = sys::monotonic_ns();
        let next_timer = self
            .timers
            .borrow()
            .iter()
            .map(|timer| timer.deadline_ns)
            .min();
        let paced = self
            .damage
            .borrow()
            .keys()
            .filter_map(|&window| self.pacer.borrow().wait(window, now))
            .min();
        let hub = hub_due.map(|tick| {
            let ticks = tick.saturating_sub(sys::clock_ticks());
            now.saturating_add(ticks.saturating_mul(lazyos_sys::time::TICK_NS))
        });
        let idle = if self.refused_until.get() > now {
            REFUSED_PARK_NS
        } else {
            CLIENT_IDLE_NS
        };
        next_timer
            .into_iter()
            .chain(paced)
            .chain(hub)
            .min()
            .unwrap_or(u64::MAX)
            .min(now.saturating_add(idle))
    }

    /// Sources the kernel would not add: a watched descriptor is dropped (the
    /// app watches another with `watch_fd`); anything else is polled for a
    /// while at [`REFUSED_PARK_NS`].
    fn refused(&self, items: &[Item]) {
        // Once per thread: a refusal (a label that denies `waitset_add`, a
        // quota) turns into a quiet poll that every session would still pass.
        if !REFUSAL_TOLD.replace(true) {
            crate::trace::line!(
                crate::trace::Channel::Ui,
                "PARK:REFUSED items={items:?} poll_ns={REFUSED_PARK_NS}"
            );
        }
        for item in items {
            match item {
                Item::Fd(_) => self.watched_fd.set(None),
                _ => self
                    .refused_until
                    .set(sys::monotonic_ns().saturating_add(CLIENT_IDLE_NS)),
            }
        }
    }

    /// A ready notification of the loop's own: the worker doorbell or the
    /// call doorbell. Taking the word is all; the pass that follows drains.
    fn collect(&self, handle: u64) {
        match self.wakeup.get() {
            Some(Some(wakeup)) if wakeup.notify() == handle => wakeup.collect(),
            _ => {
                let _ = msg::notify_take(handle);
            }
        }
    }

    /// The follows have events: an app that reads them in its beat runs it.
    fn follows_ready(&self) {
        if self.beat_on_follows.get() {
            self.fd_ready.set(true);
        }
    }

    /// This thread's call-completion doorbell, asked for once.
    fn calls_bell(&self) -> Option<u64> {
        *self
            .calls_bell
            .get_or_init(|| msg::doorbell(Doorbell::Calls).ok())
    }

    /// A window endpoint was reported hung up. Believed the second time in a
    /// row only: handle numbers are reused, so a set still holding an object
    /// closed elsewhere (a released service handle) reports its hang-up for
    /// the window that now has the number. The set has dropped the item; the
    /// next park adds the number's object afresh, and only that one hanging
    /// up too reaps the window.
    fn hung_up(&self, handle: u64) {
        let mut once = self.hung_once.borrow_mut();
        if let Some(at) = once.iter().position(|&h| h == handle) {
            once.swap_remove(at);
            drop(once);
            self.reap_closed(handle);
        } else {
            once.push(handle);
        }
    }

    /// A window endpoint hung up. With nothing left to read its peer is gone:
    /// the compositor (nothing to draw into: quit) or `inputd` (the window
    /// keeps the compositor's legacy keys). Messages still queued are read
    /// first; the next park reports the hang-up again.
    fn reap_closed(&self, handle: u64) {
        if !matches!(sys::msg_queued(handle), Ok(0)) {
            return;
        }
        for entry in self.windows.borrow_mut().values_mut() {
            let Some(surface) = entry.client.as_mut() else {
                continue;
            };
            if surface.events == handle {
                self.quit.store(true, Ordering::Relaxed);
            } else if surface
                .input
                .is_some_and(|session| session.events == handle)
            {
                surface.input = None;
            }
        }
    }
}
