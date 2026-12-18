//! S2, the cycle counter and the monotonic clock, with no CPU behind it.

/// The CPU's cycle counter: free-running; only differences mean anything.
#[inline(always)]
pub fn cycles() -> u64 {
    unimplemented!()
}

/// Periods in the gap `last..now` and the stamp to carry forward.
pub fn advance(_last: u64, _now: u64, _cycles_per_tick: u64) -> (u64, u64) {
    unimplemented!()
}

/// Calibrate the cycle counter against the tick of `tick_hz`.
///
/// # Safety
///
/// Once, at boot, before interrupts are on.
pub unsafe fn calibrate(_tick_hz: u32) {
    unimplemented!()
}

/// Set the counter's rate from another calibration.
pub fn set_rate(_cycles_per_tick: u64) {
    unimplemented!()
}

/// Tick periods since the previous timer entry (at least 1).
pub fn periods_since_last() -> u64 {
    unimplemented!()
}

/// Periods caught up beyond one per entry since boot.
pub fn missed_ticks() -> u64 {
    unimplemented!()
}

/// Cycles per tick period; 0 until calibrated.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn cycles_per_tick() -> u64 {
    unimplemented!()
}

/// Nanoseconds since boot, monotonic.
pub fn monotonic_ns() -> u64 {
    unimplemented!()
}

/// `ticks` periods plus the fraction `elapsed / per_tick`, in nanoseconds.
pub fn interpolate(_ticks: u64, _elapsed: u64, _per_tick: u64) -> u64 {
    unimplemented!()
}

/// The resolution of [`monotonic_ns`], in nanoseconds.
pub fn resolution_ns() -> u64 {
    unimplemented!()
}

/// Re-anchor the clock after a stretch without ticks.
pub fn resync() {
    unimplemented!()
}

/// `cycles` in nanoseconds, `None` before calibration.
pub fn cycles_to_ns(_cycles: u64) -> Option<u64> {
    unimplemented!()
}
