//! The cross-thread wake-up: how a worker thread tells a parked UI loop that
//! it has something for it.
//!
//! xui hands worker threads a `Proxy` whose sends end in the backend's
//! [`waker`](xui_core::backend::Backend::waker). The loop parks in the
//! thread's wait set (`crate::park`), and the waker signals a notification
//! whose wait end sits in that set: any thread of the process may signal it
//! (the handle table is the process's), a burst of signals is one wake, and
//! nothing but a signal makes it ready, so unlike a descriptor it is not
//! woken by every pipe or socket in the system.
//!
//! Level-triggered readiness is what keeps this free of lost wake-ups: a
//! signal that lands while the loop is busy leaves the word set, so the next
//! park returns at once. The word is taken by [`Wakeup::collect`], which runs
//! only after a park that saw it, so a signal is never consumed unseen.

use std::io;
use std::sync::Arc;

use lazyos_sys::msg;
use xui_core::backend::Waker;

/// The signal end workers ring; shared with every waker handed out, so it
/// outlives the backend while a worker still holds a `Proxy` (a signal after
/// the wait end closed is refused, and lost with nobody to hear it).
struct Signal(u64);

impl Signal {
    fn ring(&self) {
        let _ = msg::notify_signal(self.0, 1);
    }
}

impl Drop for Signal {
    fn drop(&mut self) {
        let _ = msg::close_handle(self.0);
    }
}

/// The notification the UI loop parks on.
pub(super) struct Wakeup {
    wait: u64,
    signal: Arc<Signal>,
}

impl Wakeup {
    /// A fresh notification; fails off LazyOS (host tests), where the loop
    /// keeps its plain wait.
    pub(super) fn new() -> io::Result<Wakeup> {
        if !lazyos_sys::detect::on_lazyos() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "not LazyOS"));
        }
        let (wait, signal) = msg::notify_create()
            .map_err(|code| io::Error::from_raw_os_error(code.unsigned_abs() as i32))?;
        Ok(Wakeup {
            wait,
            signal: Arc::new(Signal(signal)),
        })
    }

    /// A waker any thread may call: signals the notification.
    pub(super) fn waker(&self) -> Waker {
        let signal = Arc::clone(&self.signal);
        Box::new(move || signal.ring())
    }

    /// The wait end, for the park's item list.
    pub(super) fn notify(&self) -> u64 {
        self.wait
    }

    /// After a park that reported the notification ready: take its word.
    pub(super) fn collect(&self) {
        let _ = msg::notify_take(self.wait);
    }
}

impl Drop for Wakeup {
    fn drop(&mut self) {
        let _ = msg::close_handle(self.wait);
    }
}
