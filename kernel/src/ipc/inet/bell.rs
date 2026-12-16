//! The pump's doorbell (docs/performance-plan.md P4.1).
//!
//! `netd` used to look at the `AF_INET` table on a timer (every tick while a
//! socket was open, every five otherwise), so a `connect` waited up to 50 ms
//! for its request to be seen. Now everything an application does that
//! `netd` must act on rings this bell, and `netd` holds it in its wait set
//! beside its Messenger endpoint (the `Kind::Inet` doorbell object of
//! `ipc::waitset::kernel`, issue #1047):
//!
//! * a request is queued (bind, connect, listen, close);
//! * the application writes into an empty send ring (an edge: while the ring
//!   holds bytes `netd` has not taken, it is already due to look again);
//! * the application reads from a receive ring that had less than
//!   [`LOW_SPACE`] free (the only case in which `netd` can be holding bytes
//!   it could not deliver);
//! * the application drops either ring (close or `shutdown`).
//!
//! `netd`'s own reads and writes never ring, so the pump cannot wake itself.
//!
//! The owner is an atomic mirror of the table's, so a ring takes no lock of
//! this module and nests under nothing. When another task attaches, the old
//! owner's doorbell object is released: its wait end reports the peer gone
//! (a hang-up in the old `netd`'s wait set), which is how a `netd` learns it
//! was replaced.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::ipc::waitset::kernel::{self as doorbells, Kind};

/// Free bytes below which a read from a receive ring rings the bell: a
/// datagram message with its address (1478 bytes) fits in anything above.
pub const LOW_SPACE: usize = 2048;

const NO_TASK: usize = usize::MAX;

/// The attached `netd` (mirrors the table's, readable without its lock).
static OWNER: AtomicUsize = AtomicUsize::new(NO_TASK);
/// Rings over the life of the kernel (tests and soak accounting).
static RINGS: AtomicU64 = AtomicU64::new(0);

/// Ring the bell: signal the attached `netd`'s doorbell object. Takes the
/// doorbell, notification and wait-set locks and wakes: call with no lock
/// held that those may nest under (none of this module's).
pub fn ring() {
    RINGS.fetch_add(1, Ordering::Relaxed);
    let owner = OWNER.load(Ordering::Acquire);
    if owner != NO_TASK {
        doorbells::signal(owner, Kind::Inet);
    }
}

/// Whether `me` is the attached `netd` (who may open the doorbell object).
pub fn is_owner(me: usize) -> bool {
    me != NO_TASK && OWNER.load(Ordering::Acquire) == me
}

/// A new `netd` attached (or none, `None`). A previous owner that is not
/// the new one loses its doorbell: the kernel drops its signal end, so the
/// old `netd`'s wait set sees the item hang up. Takes the doorbell,
/// notification and wait-set locks: call with no `AF_INET` table lock held.
pub(super) fn set_owner(slot: Option<usize>) {
    let new = slot.unwrap_or(NO_TASK);
    let old = OWNER.swap(new, Ordering::AcqRel);
    if old != NO_TASK && old != new {
        doorbells::release(old, Kind::Inet);
    }
}

/// Times the bell has rung.
pub fn rings() -> u64 {
    RINGS.load(Ordering::Relaxed)
}
