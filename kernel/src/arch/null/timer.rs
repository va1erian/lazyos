//! The tick and the deadline timer (A6), with no CPU behind them.

/// Arm the deadline timer for `next` (a tick count), or disarm it.
#[inline(always)]
pub fn program_deadline(_next: Option<u64>, _now: u64) {
    unimplemented!()
}

/// Whether a deadline timer exists beside the periodic tick.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn deadline_available() -> bool {
    unimplemented!()
}

/// Acknowledge the tick's interrupt.
///
/// # Safety
///
/// Only from the tick's handler.
#[inline(always)]
pub unsafe fn end_of_tick() {
    unimplemented!()
}

/// Whether the tick that just arrived was armed for a deadline that passed.
#[inline(always)]
pub fn stale_tick() -> bool {
    unimplemented!()
}

/// Turn this CPU's periodic tick on or off; returns whether it was on.
#[inline(always)]
pub fn set_local_tick(_on: bool) -> bool {
    unimplemented!()
}

/// Whether the tick is held (masked) now.
#[inline(always)]
pub fn tick_held() -> bool {
    unimplemented!()
}

/// Hold or release the tick.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn set_tick_held(_held: bool) {
    unimplemented!()
}
