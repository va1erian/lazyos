//! The timer seam: what the scheduler needs from the machine's timers, and
//! nothing about which timers they are (docs/arch-abstraction-plan.md,
//! A6). Two jobs:
//!
//! * **The tick**: a periodic interrupt per CPU, 100 Hz, that enters the
//!   scheduler (`task::schedule`). The kernel can hold it off ("the tick is
//!   held": no tick and no deadline expiry on any CPU), which the suite and
//!   a few drivers use to run with interrupts on and no scheduling.
//! * **The deadline timer**: one interrupt at the next task deadline inside
//!   the current tick period, so a sleep ends when it is due rather than at
//!   the next tick. A machine without one keeps 10 ms deadlines.
//!
//! On x86-64 the tick is the PIT through the 8259 or the I/O APIC, or the
//! local APIC timer, and the deadline timer is the local APIC timer
//! (one-shot or TSC-deadline); choosing and calibrating them is
//! `tick_source`, `event_timer` and `tick_timer`, which neutral code never
//! names. An arm64 backend would run the tick and the deadlines both on the
//! generic timer's per-CPU comparator (`CNTV_CVAL_EL0` armed for the
//! earlier of the next tick boundary and the deadline, as the APIC tick's
//! TSC-deadline mode does here), and hold the tick by masking its PPI at the
//! GIC. Every function is an `#[inline(always)]` delegate, so the scheduler's
//! calls compile to what they called before.

/// Arm the deadline timer for `next` (monotonic ns), or disarm it for
/// `None`; `now` is the current `time::monotonic_ns()`. Re-arming for the
/// deadline already armed costs a comparison, so the scheduler calls this
/// on every entry. `None` never stops the tick. On a secondary CPU the
/// deadline is handed to the CPU whose timer serves deadlines. Call with
/// interrupts off. Does nothing without a deadline timer.
#[inline(always)]
pub fn program_deadline(next: Option<u64>, now: u64) {
    super::event_timer::program(next, now);
}

/// Whether deadlines get their own interrupt (else they wait for a tick).
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn deadline_available() -> bool {
    super::event_timer::available()
}

/// Acknowledge the tick interrupt and arm the next one where the timer is
/// one-shot (x86-64: an EOI at the 8259 or the local APIC; a generic
/// timer: write the next compare value).
///
/// # Safety
/// Call once from the tick handler, after the tick was counted.
#[inline(always)]
pub unsafe fn end_of_tick() {
    // SAFETY: the caller's contract is `end_of_tick`'s.
    unsafe { super::tick_source::end_of_tick() }
}

/// Whether this tick entry is a tick the timer had already raised when the
/// tick was held; it is acknowledged here and must be ignored, so "held"
/// means no tick at all (x86-64: the local APIC delivers a vector already
/// pending whatever its mask says now). A backend whose controller withdraws
/// a pending interrupt when it is masked returns `false`.
#[inline(always)]
pub fn stale_tick() -> bool {
    super::tick_source::stale_tick()
}

/// Start (`true`) or stop this CPU's own periodic tick; whether a tick now
/// runs. For secondary CPUs only: the boot CPU's tick is set up at boot and
/// shares its timer with the deadlines, so stopping it here would lose them.
#[inline(always)]
pub fn set_local_tick(on: bool) -> bool {
    super::tick_source::set_ap_tick(on)
}

/// Whether the tick is held (no tick and no deadline expiry on any CPU).
#[inline(always)]
pub fn tick_held() -> bool {
    super::irqchip::is_masked(0)
}

/// Hold (`true`) or release the tick. Releasing it counts periods from now
/// on: time spent held is not owed as catch-up ticks.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn set_tick_held(held: bool) {
    super::irqchip::set_masked(0, held);
}
