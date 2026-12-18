//! The tick and the deadline timer (A6) on WebAssembly: the tick is the
//! backend's own (`gates::tick_if_due`, delivered when the mask opens and a
//! period has passed), held or released by a word; there is no separate
//! deadline timer, so expiry waits for the next tick.

use core::sync::atomic::{AtomicBool, Ordering};

/// Whether the tick is held (masked).
static HELD: AtomicBool = AtomicBool::new(false);
/// Whether this CPU's periodic tick runs at all.
static LOCAL: AtomicBool = AtomicBool::new(true);

/// No deadline timer: the periodic tick checks expiry.
#[inline(always)]
pub fn program_deadline(_next: Option<u64>, _now: u64) {}

/// Whether a deadline timer exists beside the periodic tick: no.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn deadline_available() -> bool {
    false
}

/// Acknowledge the tick: nothing to acknowledge.
///
/// # Safety
///
/// Only from the tick's handler.
#[inline(always)]
pub unsafe fn end_of_tick() {}

/// Never: no controller accepts a tick that a mask then strands (the
/// APIC case `schedule::decide` drops). A tick that comes due while masked
/// is owed through `time::LATCHED` instead, and is a real one.
#[inline(always)]
pub fn stale_tick() -> bool {
    false
}

/// Turn this CPU's periodic tick on or off; returns whether it was on.
#[inline(always)]
pub fn set_local_tick(on: bool) -> bool {
    LOCAL.swap(on, Ordering::Relaxed)
}

/// Whether the tick is held (masked) now.
#[inline(always)]
pub fn tick_held() -> bool {
    HELD.load(Ordering::Relaxed)
}

/// Hold or release the tick.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn set_tick_held(held: bool) {
    HELD.store(held, Ordering::Relaxed);
}

/// Whether a tick may be delivered: released and running.
pub(super) fn tick_open() -> bool {
    !tick_held() && LOCAL.load(Ordering::Relaxed)
}
