//! A park point for the suite between an operation's walk and its call
//! ([`Vfs::guarded_hold`](super::Vfs)), compiled only with `LAZYOS_TESTS=1`.
//!
//! On a filesystem called with the table held (ext2) nothing parks there in
//! a quiet test, though a busy box can park a task anywhere it takes the
//! table: the vfs_unlock suite parks one operation there to show that a
//! rename on the same volume waits for it.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::arch::clock::monotonic_ns;
use crate::task::wait::WaitQueue;
use crate::task::WaitKind;

static ARMED: AtomicBool = AtomicBool::new(false);
static HOLD: AtomicBool = AtomicBool::new(false);
static PARKED: AtomicUsize = AtomicUsize::new(0);
static NAPS: WaitQueue = WaitQueue::new(WaitKind::Sleep);

/// The longest a parked operation waits for [`release`].
const LIMIT_NS: u64 = 3_000_000_000;

/// Park the next operation that walked, until [`release`].
pub fn arm() {
    HOLD.store(true, Ordering::Release);
    ARMED.store(true, Ordering::Release);
}

/// Let the parked operation go (and disarm one that never came).
pub fn release() {
    ARMED.store(false, Ordering::Release);
    HOLD.store(false, Ordering::Release);
}

/// Operations parked here right now.
pub fn parked() -> usize {
    PARKED.load(Ordering::Acquire)
}

/// Called after a walk, with the names held, before the call.
pub(super) fn walked() {
    if !ARMED.swap(false, Ordering::AcqRel) {
        return;
    }
    PARKED.fetch_add(1, Ordering::AcqRel);
    let deadline = monotonic_ns() + LIMIT_NS;
    while HOLD.load(Ordering::Acquire) && monotonic_ns() < deadline {
        NAPS.wait_ns(crate::task::current(), Some(monotonic_ns() + 100_000));
    }
    PARKED.fetch_sub(1, Ordering::AcqRel);
}
