//! The backend event loop: timer firing and one tick's worth of work.

use std::sync::atomic::Ordering;

use xui_core::backend::{Event, TimerId, WidgetId, WindowId};
use xui_core::Rect;

use crate::sys;

use super::{LazyOSBackend, Mode, CLIENT_IDLE_NS, FD_TIMER};

/// How long a park lasts when more endpoints are open than one wait can
/// name (the overflow ones are then polled).
const OVERFLOW_PARK_NS: u64 = 10_000_000;

impl LazyOSBackend {
    /// Deliver every due timer's `Timer` event and re-arm it for its period.
    ///
    /// Only `window`'s own timers fire: the backend serves several windows and
    /// a `Timer` event must reach the window that armed it.
    fn fire_timers(&self, window: WindowId) {
        let now = sys::monotonic_ns();
        let mut due = Vec::new();
        for timer in self.timers.borrow_mut().iter_mut() {
            if timer.window == window.raw() && now >= timer.deadline_ns {
                due.push(timer.id);
                timer.deadline_ns = next_deadline(timer.deadline_ns, timer.period_ns, now);
            }
        }
        // A watched descriptor became readable: the primary window hears it
        // as the `FD_TIMER` timer, at once rather than at its next poll.
        let primary = self.primary.get() == Some(window);
        if primary && self.fd_ready.replace(false) {
            due.push(FD_TIMER.0);
        }
        for id in due {
            self.deliver(window, WidgetId::NONE, &Event::Timer { id: TimerId(id) });
        }
    }

    /// The doorbell, created on first use (client mode only).
    pub(super) fn wakeup(&self) -> Option<&super::wakeup::Wakeup> {
        if !self.is_client() {
            return None;
        }
        self.wakeup
            .get_or_init(|| super::wakeup::Wakeup::new().ok())
            .as_ref()
    }

    /// Wake the loop whenever Linux descriptor `fd` is readable (or hung
    /// up), and tell the primary window with a `Timer` event whose id is
    /// [`FD_TIMER`]: the desktop Terminal reads its pty master the moment the
    /// shell writes, instead of on a poll timer. One descriptor per app;
    /// client mode only (an owner-mode app keeps its own pacing).
    pub fn watch_fd(&self, fd: i32) {
        // The number may now name a different file than the one registered
        // under it: drop the registration so the next park adds this one.
        if let Some(Some(wakeup)) = self.wakeup.get() {
            wakeup.forget();
        }
        self.watched_fd.set((fd >= 0).then_some(fd));
    }

    /// Whether the descriptor given to [`watch_fd`](Self::watch_fd) wakes the
    /// loop: client mode, and the registration has not failed. Otherwise the
    /// app has to come back for data it left unread on a timer of its own.
    pub fn wakes_on_fd(&self) -> bool {
        self.is_client() && self.watched_fd.get().is_some()
    }

    /// One event-loop iteration: drain input, flush widget messages, run due
    /// timers, and repaint when something is dirty.
    pub(super) fn tick(&self, window: WindowId) {
        use crate::stall::{self, SLOW_NS, SLOW_PASS_NS};
        let began = stall::start();
        match &self.mode {
            Mode::Owner { .. } => self.pump_input(window),
            Mode::Client(_) => {
                let (events, session) = self
                    .windows
                    .borrow()
                    .get(&window.raw())
                    .and_then(|entry| entry.client.as_ref())
                    .map(|surface| (surface.events, surface.input.map(|s| s.events)))
                    .unzip();
                if let Some(events) = events {
                    self.replay_open_configure(window);
                    self.pump_client_input(window, events);
                }
                if let Some(Some(session)) = session {
                    self.pump_session_input(window, session);
                }
            }
        }
        stall::finish(began, SLOW_NS, "input", || {
            format!("window={}", window.raw())
        });
        // A wake drains the message queue; widget mappers enqueue while an
        // input record is being routed, so this runs after every batch. The
        // async call lane rides the same pass: completions the doorbell (or
        // a pass past its own drain) reported are handed over here, so a
        // callback lands its message before this tick's `Wake`, and its
        // cost reads in the same `update` stall measurement as the rest.
        let began = stall::start();
        super::calls::drain();
        self.deliver(window, WidgetId::NONE, &Event::Wake);
        self.fire_timers(window);
        // Timer messages joined the queue after the wake above; drain them in
        // the same pass so a refresh paints without a poll-period delay.
        self.deliver(window, WidgetId::NONE, &Event::Wake);
        stall::finish(began, SLOW_NS, "update", || {
            format!("window={}", window.raw())
        });
        if self.needs_present(window) && self.paced(window).is_none() {
            let began = stall::start();
            if self.present(window) && matches!(self.mode, Mode::Client(_)) {
                self.pacer
                    .borrow_mut()
                    .presented(window.raw(), sys::monotonic_ns());
            }
            stall::finish(began, SLOW_PASS_NS, "present", || {
                format!("window={}", window.raw())
            });
        }
    }

    /// Repaint every window when a bitmap icon got its pixels since the last
    /// pass: a themed menu or toolbar icon is decoded on a worker
    /// (`crate::menuicon`), and whatever drew it while it was empty must
    /// draw it again. The worker rings the doorbell, so this runs at once.
    pub(super) fn repaint_for_icons(&self) {
        let revision = xui_core::icon::bitmap_revision();
        if self.icon_revision.replace(revision) == revision {
            return;
        }
        let windows: Vec<(u64, Rect)> = self
            .windows
            .borrow()
            .iter()
            .map(|(raw, entry)| (*raw, Rect::new(0, 0, entry.width, entry.height)))
            .collect();
        if self.is_client() {
            for (raw, full) in windows {
                self.add_damage(WindowId::from_raw(raw), full);
            }
        }
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Client mode: park until a window's compositor or input-session
    /// endpoint has a message, or the next timer is due (P3.8), instead of a
    /// one-tick receive per window per pass. A window with damage still
    /// waiting (no free buffer until a `FrameDone`) is woken by that event.
    /// More endpoints than one wait can name falls back to a one-tick nap.
    pub(super) fn park_client(&self) {
        let mut handles = [0u64; sys::WAIT_MAX_ENDPOINTS];
        let mut count = 0;
        let mut overflow = false;
        for entry in self.windows.borrow().values() {
            let Some(surface) = entry.client.as_ref() else {
                continue;
            };
            let session = surface.input.map(|session| session.events);
            for handle in core::iter::once(surface.events).chain(session) {
                match handles.get_mut(count) {
                    Some(slot) => {
                        *slot = handle;
                        count += 1;
                    }
                    None => overflow = true,
                }
            }
        }
        let now = sys::monotonic_ns();
        let next_timer = self
            .timers
            .borrow()
            .iter()
            .map(|timer| timer.deadline_ns)
            .min();
        let idle = if overflow {
            OVERFLOW_PARK_NS
        } else {
            CLIENT_IDLE_NS
        };
        // Damage held back by the pacer (`pacing.rs`) is presented at its slot.
        let paced = self
            .damage
            .borrow()
            .keys()
            .filter_map(|&window| self.pacer.borrow().wait(window, now))
            .min();
        let deadline = next_timer
            .into_iter()
            .chain(paced)
            .min()
            .unwrap_or(u64::MAX)
            .min(now.saturating_add(idle));
        // With a doorbell the wait names the set holding it and the watched
        // descriptor; without one, the watched descriptor itself. Calls the
        // app began (issue #725) ring beside both: the loop wakes for each
        // completion and the tick's drain hands them to the callbacks.
        let wakeup = self.wakeup.get().and_then(Option::as_ref);
        let mut flags = match wakeup {
            Some(wakeup) => {
                if wakeup.watch(self.watched_fd.get()).is_err() {
                    self.watched_fd.set(None);
                }
                sys::WAIT_FD | (wakeup.epoll_fd() as u64) << sys::WAIT_FD_SHIFT
            }
            None => match self.watched_fd.get() {
                Some(fd) => sys::WAIT_FD | (fd as u64) << sys::WAIT_FD_SHIFT,
                None => 0,
            },
        };
        if super::calls::in_flight() {
            flags |= sys::WAIT_CALLS;
        }
        if count == 0 && flags == 0 {
            sys::sleep_millis(deadline.saturating_sub(now).div_ceil(1_000_000));
            return;
        }
        match sys::msg_wait_any_ns(&handles[..count], flags, deadline) {
            Ok(mask) => {
                if mask & sys::FD_READY != 0 {
                    // Through the set, the watched descriptor is ready only
                    // when it says so; a bare doorbell ring needs nothing
                    // more than the next tick, which drains the proxy.
                    let watched = wakeup.is_none_or(|wakeup| wakeup.collect());
                    if watched {
                        self.fd_ready.set(true);
                    }
                }
                self.reap_closed(&handles[..count], mask);
            }
            Err(code) if code == -sys::errno::ETIMEDOUT => {}
            // A signal ended the wait: it is delivered on the way back to
            // user mode (a `SIGTERM` ends the app there); otherwise wait again.
            Err(code) if code == -sys::errno::ECANCELED || code == -sys::errno::EINTR => {}
            // Never spin on a refused wait (a descriptor that went away is
            // dropped, so the next park waits on the endpoints alone).
            Err(_) => {
                self.watched_fd.set(None);
                sys::sleep_millis(10);
            }
        }
    }

    /// A ready endpoint with nothing queued has a closed peer: the
    /// compositor (nothing to draw into: quit) or `inputd` (the window keeps
    /// the compositor's legacy keys). Forget it, or every park would return
    /// at once.
    fn reap_closed(&self, handles: &[u64], mask: u64) {
        for (index, &handle) in handles.iter().enumerate() {
            if mask & (1 << index) == 0 || !matches!(sys::msg_queued(handle), Ok(0)) {
                continue;
            }
            let mut probe = [0u8; 16];
            let closed = matches!(
                sys::msg_recv(handle, &mut probe, sys::EXPIRED_DEADLINE),
                Err(code) if code == -sys::errno::EPIPE
            );
            if !closed {
                continue;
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

    /// Hand the app the `Configure` that `ClientWindow::open` consumed to
    /// size the first buffer, so it re-flows exactly as if it had arrived
    /// after startup. The buffer and painting surface were already created at
    /// that size, so only the `Resize` is delivered: attaching another buffer
    /// could fail and lose the event for nothing.
    fn replay_open_configure(&self, window: WindowId) {
        let (pending, events) = {
            let mut windows = self.windows.borrow_mut();
            let Some(surface) = windows
                .get_mut(&window.raw())
                .and_then(|entry| entry.client.as_mut())
            else {
                return;
            };
            (
                surface.pending_configure.take(),
                std::mem::take(&mut surface.pending_events),
            )
        };
        if let Some((width, height)) = pending {
            self.deliver(window, WidgetId::NONE, &Event::Resize { width, height });
            self.add_damage(window, Rect::new(0, 0, width, height));
            self.dirty.store(true, Ordering::Relaxed);
        }
        // Input that raced the open, after the resize it was typed against.
        for event in events {
            self.route_client_event(window, event);
        }
    }

    /// Client mode: when `window` may present next, `None` when it may now (`pacing.rs`). Its damage
    /// waits in the damage map meanwhile, and [`park_client`](Self::park_client) wakes for the slot.
    fn paced(&self, window: WindowId) -> Option<u64> {
        match &self.mode {
            Mode::Owner { .. } => None,
            Mode::Client(_) => self.pacer.borrow().wait(window.raw(), sys::monotonic_ns()),
        }
    }

    /// Whether `window` has something to commit. Owner mode has one screen
    /// and one flag. A client has a surface per window, and the flag is
    /// shared, so one window's tick must not consume another's pending
    /// repaint (a folder window opened, or changed by input, while a sibling
    /// ticks): the per-window damage map decides instead.
    fn needs_present(&self, window: WindowId) -> bool {
        let flagged = self.dirty.swap(false, Ordering::Relaxed);
        match &self.mode {
            Mode::Owner { .. } => flagged,
            Mode::Client(_) => self.damage.borrow().contains_key(&window.raw()),
        }
    }
}

/// A repeating timer's next deadline after it fired at `now`: one period on
/// from the last deadline, so its cadence does not drift by the loop's
/// lateness, but never in the past (a loop stalled for several periods fires
/// once, not once per missed period).
fn next_deadline(deadline: u64, period: u64, now: u64) -> u64 {
    let next = deadline.saturating_add(period);
    if next > now {
        next
    } else {
        now.saturating_add(period)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_window::ClientState;
    use crate::display::Client;
    use crate::sys::DisplayInfo;

    fn client_backend() -> LazyOSBackend {
        LazyOSBackend::with_mode(Mode::Client(std::cell::RefCell::new(ClientState::new(
            Client::detached(),
        ))))
    }

    fn window(raw: u64) -> WindowId {
        WindowId::from_raw(raw)
    }

    #[test]
    fn timers_keep_their_cadence_without_bursting() {
        // On time or a little late: one period on from the deadline.
        assert_eq!(next_deadline(100, 16, 100), 116);
        assert_eq!(next_deadline(100, 16, 105), 116);
        // Several periods late: one firing, then a period from now.
        assert_eq!(next_deadline(100, 16, 170), 186);
        assert_eq!(next_deadline(u64::MAX - 1, 16, 5), u64::MAX);
    }

    #[test]
    fn one_windows_tick_does_not_consume_another_windows_repaint() {
        let backend = client_backend();
        // Window B's widgets are created (damage and the shared flag set)
        // while window A ticks; A's tick then clears the shared flag.
        backend.add_damage(window(2), Rect::new(0, 0, 10, 10));
        backend.dirty.store(true, Ordering::Relaxed);
        assert!(!backend.needs_present(window(1)), "A had no damage");
        assert!(backend.needs_present(window(2)), "B's repaint was lost");
    }

    #[test]
    fn a_window_stays_pending_until_it_commits() {
        let backend = client_backend();
        backend.add_damage(window(2), Rect::new(0, 0, 4, 4));
        // Cross-window change: A ticks (twice) before B does.
        assert!(!backend.needs_present(window(1)));
        assert!(!backend.needs_present(window(1)));
        assert!(backend.needs_present(window(2)));
        assert!(
            backend.needs_present(window(2)),
            "damage persists until taken"
        );
        assert_eq!(
            backend.take_damage(window(2), Rect::new(0, 0, 8, 8)),
            Rect::new(0, 0, 4, 4)
        );
        assert!(!backend.needs_present(window(2)));
    }

    #[test]
    fn owner_mode_still_follows_the_shared_flag() {
        let backend = LazyOSBackend::with_mode(Mode::Owner {
            display: DisplayInfo::default(),
        });
        assert!(!backend.needs_present(window(1)));
        backend.dirty.store(true, Ordering::Relaxed);
        assert!(backend.needs_present(window(1)));
        assert!(!backend.needs_present(window(1)), "the flag is consumed");
    }

    #[test]
    fn a_filled_icon_repaints_every_window_once() {
        struct Sink;
        impl xui_core::router::WidgetHost for Sink {
            fn deliver(&self, _target: WidgetId, _event: &Event) -> bool {
                true
            }
        }
        let backend = client_backend();
        for raw in [1, 2] {
            let window = super::super::Window::for_tests(std::rc::Rc::new(Sink));
            backend.windows.borrow_mut().insert(raw, window);
        }
        let full = Rect::new(0, 0, 64, 64);
        backend.repaint_for_icons();
        for raw in [1, 2] {
            backend.take_damage(window(raw), full);
        }
        backend.repaint_for_icons();
        assert!(!backend.needs_present(window(1)), "no new icon, no repaint");

        let icon = xui_core::icon::BitmapIcon::empty();
        let pixels = xui_core::image::Image::from_rgba(1, 1, vec![0xFF; 4]).expect("image");
        icon.set_images([pixels]);
        backend.repaint_for_icons();
        for raw in [1, 2] {
            assert!(backend.needs_present(window(raw)), "window {raw} repaints");
            assert_eq!(backend.take_damage(window(raw), full), full, "all of it");
        }
        backend.repaint_for_icons();
        assert!(!backend.needs_present(window(1)), "and only once");
        icon.release();
    }
}
