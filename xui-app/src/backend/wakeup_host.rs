//! The wake-up on a host that is not Linux: none.
//!
//! The real one (`wakeup.rs`) is a LazyOS notification. A Windows or macOS
//! host builds this crate for tools that never run a backend (`lzpack`
//! packages a LazyRAD project), so `new` fails and the loop falls back to
//! its plain wait, as it does when the real one cannot be created.

use std::io;

use xui_core::backend::Waker;

/// Never constructed: [`Wakeup::new`] always fails.
pub(super) struct Wakeup;

impl Wakeup {
    pub(super) fn new() -> io::Result<Wakeup> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no notifications on this host",
        ))
    }

    pub(super) fn waker(&self) -> Waker {
        Box::new(|| {})
    }

    pub(super) fn notify(&self) -> u64 {
        0
    }

    pub(super) fn collect(&self) {}
}
