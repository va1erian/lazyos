//! S2 on WebAssembly: the counter is the host's monotonic clock in
//! nanoseconds (`performance.now()` in a page, `process.hrtime` in Node),
//! so it needs no calibration: a 100 Hz tick is 10,000,000 of it. The tick
//! bookkeeping is the x86-64 backend's, over that counter, except that a
//! late period is caught up rather than forgiven ([`advance`]).

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The tick period in nanoseconds (100 Hz), which is also cycles per tick.
pub(super) const PERIOD_NS: u64 = 10_000_000;
/// A late tick counts as on time within this fraction of a period.
const TOLERANCE_DIV: u64 = 8;

/// Cycles per tick: 0 until [`calibrate`] (the boot's tick setup).
static CYCLES_PER_TICK: AtomicU64 = AtomicU64::new(0);
/// The counter at the last tick boundary taken.
static LAST: AtomicU64 = AtomicU64::new(0);
/// Periods caught up beyond one per entry since boot.
static MISSED: AtomicU64 = AtomicU64::new(0);
/// A period that came due before a [`resync`]: still owed to the tick, as a
/// CPU's timer interrupt, once raised, stays pending however the counter is
/// re-anchored.
static LATCHED: AtomicBool = AtomicBool::new(false);
/// The largest [`monotonic_ns`] handed out, so it never goes back.
static LAST_NS: AtomicU64 = AtomicU64::new(0);

/// The counter: the host's monotonic nanoseconds.
#[inline(always)]
pub fn cycles() -> u64 {
    crate::platform::host::now_ns()
}

/// Periods in the gap `last..now` and the stamp to carry forward: the
/// x86-64 rule (floor with an eighth of a period of slack, at least one),
/// except that one period's stamp stays on the period grid too. The host
/// wakes a sleeping Worker late (a Windows host by up to its 15.6 ms timer),
/// and the lateness must come back as an extra period later, or the tick
/// clock falls behind the counter for good.
pub fn advance(last: u64, now: u64, cycles_per_tick: u64) -> (u64, u64) {
    if cycles_per_tick == 0 {
        return (1, now);
    }
    let elapsed = now.wrapping_sub(last);
    let n = ((elapsed + cycles_per_tick / TOLERANCE_DIV) / cycles_per_tick).max(1);
    let stamp = last.wrapping_add(n * cycles_per_tick);
    // A stamp ahead of `now` (an early entry, the slack) or a period and
    // more behind it (a gap too long to carry) restarts the grid at `now`.
    if now.wrapping_sub(stamp) > cycles_per_tick {
        (n, now)
    } else {
        (n, stamp)
    }
}

/// The counter is nanoseconds: one tick of `tick_hz` is a fixed count.
///
/// # Safety
///
/// Once, at boot (as the x86-64 backend's).
pub unsafe fn calibrate(tick_hz: u32) {
    set_rate(1_000_000_000 / u64::from(tick_hz.max(1)));
}

/// Set the counter's rate from another calibration.
pub fn set_rate(cycles_per_tick: u64) {
    CYCLES_PER_TICK.store(cycles_per_tick, Ordering::Relaxed);
    LAST.store(cycles(), Ordering::Relaxed);
}

/// Tick periods since the previous timer entry (at least 1).
pub fn periods_since_last() -> u64 {
    LATCHED.store(false, Ordering::Relaxed);
    let now = cycles();
    let last = LAST.load(Ordering::Relaxed);
    let (periods, stamp) = advance(last, now, CYCLES_PER_TICK.load(Ordering::Relaxed));
    LAST.store(stamp, Ordering::Relaxed);
    if periods > 1 {
        MISSED.fetch_add(periods - 1, Ordering::Relaxed);
    }
    periods
}

/// Whether a tick period has passed since the last boundary taken.
pub(super) fn period_due() -> bool {
    LATCHED.load(Ordering::Relaxed) || period_elapsed()
}

/// Whether the counter has run a whole period past the last boundary.
fn period_elapsed() -> bool {
    let per_tick = CYCLES_PER_TICK.load(Ordering::Relaxed);
    per_tick != 0 && cycles().wrapping_sub(LAST.load(Ordering::Relaxed)) >= per_tick
}

/// Nanoseconds until the next tick boundary (0 when one is due).
pub(super) fn until_next_tick() -> u64 {
    if LATCHED.load(Ordering::Relaxed) {
        return 0;
    }
    let per_tick = CYCLES_PER_TICK.load(Ordering::Relaxed).max(1);
    let elapsed = cycles().wrapping_sub(LAST.load(Ordering::Relaxed));
    per_tick.saturating_sub(elapsed)
}

/// Nanoseconds until a tick is `grace` past due (0 once it is): the
/// deadline timer's wait (`preempt`). A period while uncalibrated.
pub(super) fn until_overdue(grace: u64) -> u64 {
    let per_tick = CYCLES_PER_TICK.load(Ordering::Relaxed);
    if per_tick == 0 {
        return PERIOD_NS;
    }
    let elapsed = cycles().wrapping_sub(LAST.load(Ordering::Relaxed));
    let late = if LATCHED.load(Ordering::Relaxed) {
        elapsed.max(per_tick)
    } else {
        elapsed
    };
    (per_tick + grace).saturating_sub(late)
}

/// Periods caught up beyond one per entry since boot.
pub fn missed_ticks() -> u64 {
    MISSED.load(Ordering::Relaxed)
}

/// Cycles per tick period; 0 until calibrated.
pub fn cycles_per_tick() -> u64 {
    CYCLES_PER_TICK.load(Ordering::Relaxed)
}

/// Nanoseconds since boot, monotonic: whole ticks plus the counter's
/// fraction of the current one, as on x86-64.
pub fn monotonic_ns() -> u64 {
    let (ticks, last) = super::irq::without(|| {
        (
            crate::task::TICKS.load(Ordering::Relaxed),
            LAST.load(Ordering::Relaxed),
        )
    });
    let ns = interpolate(
        ticks,
        cycles().wrapping_sub(last),
        CYCLES_PER_TICK.load(Ordering::Relaxed),
    );
    LAST_NS.fetch_max(ns, Ordering::Relaxed).max(ns)
}

/// `ticks` periods plus the fraction `elapsed / per_tick`, in nanoseconds.
pub fn interpolate(ticks: u64, elapsed: u64, per_tick: u64) -> u64 {
    let whole = ticks.saturating_mul(PERIOD_NS);
    if per_tick == 0 {
        return whole;
    }
    let elapsed = elapsed.min(per_tick - 1);
    whole + (u128::from(elapsed) * u128::from(PERIOD_NS) / u128::from(per_tick)) as u64
}

/// The resolution of [`monotonic_ns`], in nanoseconds.
pub fn resolution_ns() -> u64 {
    if CYCLES_PER_TICK.load(Ordering::Relaxed) == 0 {
        PERIOD_NS
    } else {
        1
    }
}

/// Re-anchor the clock after a stretch without ticks.
pub fn resync() {
    if period_elapsed() {
        LATCHED.store(true, Ordering::Relaxed);
    }
    LAST.store(cycles(), Ordering::Relaxed);
}

/// `cycles` in nanoseconds, `None` before calibration.
pub fn cycles_to_ns(cycles: u64) -> Option<u64> {
    let per_tick = CYCLES_PER_TICK.load(Ordering::Relaxed);
    if per_tick == 0 {
        return None;
    }
    Some((u128::from(cycles) * u128::from(PERIOD_NS) / u128::from(per_tick)) as u64)
}
