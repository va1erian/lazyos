//! The deadline timer (docs/performance-plan.md, P2.2): an APIC timer
//! interrupt at the next task deadline, so a sleep or timeout ends when it
//! is due instead of at the next 100 Hz tick.
//!
//! Two backends, one interface ([`program`], the [`VECTOR`] handler):
//!
//! * **The PIT is the tick.** The APIC timer, otherwise unused, runs one-shot
//!   on [`VECTOR`] at deadlines between two ticks; the PIT still drives
//!   `TICKS`, the scheduler quantum and the issue #344 catch-up.
//! * **The APIC timer is the tick** (a PC whose PIT is gated, or
//!   `LAZYOS_TIMER=lapic`). The same timer serves both (`tick_timer`): it is
//!   armed for the earlier of the next tick boundary and the deadline, in
//!   TSC-deadline mode where the CPU has it, else one-shot. A deadline
//!   expiry arrives on [`VECTOR`], a tick boundary on the tick vector, so
//!   the tick's accounting is unchanged.
//!
//! The handler runs the same expiry as a scheduler entry
//! (`task::expire_due`) and then the P1 preemption point, so a woken task
//! that should run now does. `LAZYOS_EVENT_TIMER=0` builds a kernel without
//! a deadline timer (deadlines at ticks, 10 ms resolution), for comparison;
//! `LAZYOS_EVENT_TIMER=oneshot` keeps an APIC tick out of TSC-deadline mode.
//!
//! Calibration: with the PIT as the tick, the APIC timer is counted over a
//! few milliseconds of TSC, whose rate the PIT calibration already measured;
//! with the APIC as the tick, `arch::tick_source`'s calibration gives both rates.
//! Deadlines are programmed relative to `monotonic_ns`; a timer that fires a
//! little early (the two calibrations disagree slightly) finds nothing due
//! and is re-armed for the remainder.
//!
//! Only a deadline inside the current tick period is ever armed
//! (`task::expire_deadlines` decides; a later one waits for the tick that
//! begins its period). `monotonic_ns` cannot pass the end of the period the
//! last counted tick began, so a deadline beyond it could not be found due
//! until the tick's interrupt arrives; re-arming for it meanwhile would be
//! an interrupt every `MIN_NS` for as long as that interrupt is late.
//! Arming within one period also bounds the drift between the APIC rate and
//! the clock to the calibration error over 10 ms.

use core::sync::atomic::{AtomicU64, Ordering};

use x86_64::structures::idt::InterruptStackFrameValue;

use super::{lapic, tick_timer, time};

crate::arch::gsgate::irq_gate!(event_timer_gate => handler);

/// The deadline timer's vector, next to the APIC tick's.
pub const VECTOR: u8 = lapic::TIMER_VECTOR + 1;

/// Divided APIC timer counts per second; 0 when there is no deadline timer.
static RATE: AtomicU64 = AtomicU64::new(0);
/// The deadline (monotonic ns) the timer is armed for; `u64::MAX` when idle.
/// With the APIC as the tick, the deadline only (the tick boundary is
/// `tick_timer`'s).
static ARMED: AtomicU64 = AtomicU64::new(u64::MAX);
/// The APIC id of the CPU whose timer this is (the boot CPU's, which ran
/// [`init`]): an AP's earlier deadline is forwarded to it (S8.3c).
static OWNER_APIC: AtomicU64 = AtomicU64::new(0);

/// Shortest interval programmed: a deadline already due, or one closer than
/// this, still gets an interrupt (the caller may be about to halt), just
/// not one that lands before the handler has returned, even under TCG.
const MIN_NS: u64 = 20_000;
/// TSC cycles the APIC timer is counted over, as a fraction of a tick.
const CALIBRATION_TICK_FRACTION: u64 = 4;

#[inline]
fn rdtsc() -> u64 {
    // SAFETY: `rdtsc` reads a CPU counter; no memory or privilege effects.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Whether deadlines get their own interrupt.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn available() -> bool {
    RATE.load(Ordering::Relaxed) != 0
}

/// The APIC timer rate the deadline timer was calibrated to (0 without one).
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn rate() -> u64 {
    RATE.load(Ordering::Relaxed)
}

/// Bring up the deadline timer, with the PIT as the tick. Runs once from
/// `timer::init`, after the TSC calibration, with interrupts off. Leaves it
/// unavailable (and says why) when anything is missing.
pub fn init(madt_address: Option<u64>) {
    if option_env!("LAZYOS_EVENT_TIMER") == Some("0") {
        crate::serial_println!("timer: deadline timer off (LAZYOS_EVENT_TIMER=0)");
        return;
    }
    let per_tick = time::cycles_per_tick();
    if per_tick == 0 {
        crate::serial_println!("timer: no deadline timer: the TSC is not calibrated");
        return;
    }
    if let Err(why) = lapic::init(madt_address) {
        crate::serial_println!("timer: no deadline timer: {why}");
        return;
    }
    let Some(rate) = measure(per_tick) else {
        crate::serial_println!("timer: no deadline timer: the APIC timer does not count");
        return;
    };
    lapic::start_oneshot(VECTOR);
    OWNER_APIC.store(u64::from(lapic::id()), Ordering::Relaxed);
    RATE.store(rate, Ordering::Relaxed);
    crate::serial_println!(
        "timer: deadline timer: APIC one-shot, {rate} counts/s ({} ns resolution)",
        1_000_000_000u64.div_ceil(rate)
    );
}

/// Bring up the deadline timer on an APIC tick that serves deadlines too
/// (`tick_timer` already started): `rate` divided APIC counts per second.
pub fn init_with_apic_tick(rate: u64) {
    OWNER_APIC.store(u64::from(lapic::id()), Ordering::Relaxed);
    RATE.store(rate, Ordering::Relaxed);
    crate::serial_println!(
        "timer: deadline timer: the APIC tick, {} mode ({rate} counts/s)",
        tick_timer::mode().name()
    );
}

/// Count the APIC timer (divided) over a quarter tick of TSC; counts per
/// second, or `None` when it did not move.
fn measure(per_tick: u64) -> Option<u64> {
    lapic::start_free_run();
    let window = per_tick / CALIBRATION_TICK_FRACTION;
    let (apic0, tsc0) = (lapic::remaining(), rdtsc());
    while rdtsc().wrapping_sub(tsc0) < window {
        core::hint::spin_loop();
    }
    let (apic1, tsc1) = (lapic::remaining(), rdtsc());
    let counted = u128::from(apic0.checked_sub(apic1)?);
    let cycles = u128::from(tsc1.wrapping_sub(tsc0));
    let tsc_hz = u128::from(per_tick) * u128::from(super::timer_cal::HZ);
    let rate = (counted * tsc_hz / cycles.max(1)) as u64;
    (rate > 0).then_some(rate)
}

/// Divided APIC counts for `ns` at `rate` counts per second, within the
/// timer's 32-bit range (a longer wait fires early and is re-armed).
pub fn counts_for(ns: u64, rate: u64) -> u32 {
    let counts = u128::from(ns) * u128::from(rate) / 1_000_000_000;
    counts.clamp(1, u128::from(u32::MAX)) as u32
}

/// TSC cycles for `ns` at `per_tick` cycles per 10 ms tick, rounded up so an
/// interrupt armed with it never comes before the clock reaches the deadline.
pub fn cycles_for(ns: u64, per_tick: u64) -> u64 {
    let cycles = (u128::from(ns) * u128::from(per_tick)).div_ceil(10_000_000);
    cycles.min(u128::from(u64::MAX)) as u64
}

/// The TSC at which monotonic `deadline` falls, read now (`now` is the
/// current `monotonic_ns`), at least [`MIN_NS`] ahead.
fn tsc_for(deadline: u64, now: u64) -> u64 {
    let ns = deadline.saturating_sub(now).max(MIN_NS);
    rdtsc().saturating_add(cycles_for(ns, time::cycles_per_tick()))
}

/// Arm the timer for `next` (monotonic ns), or stop it for `None`; `now`
/// is the current `monotonic_ns`. Re-arming for the deadline already
/// programmed does nothing, so calling this on every scheduler entry costs
/// a comparison. Call with interrupts off (the task table is held).
///
/// With the APIC as the tick, `None` leaves the timer armed for the next
/// tick boundary (`tick_timer`), never stopped.
pub fn program(next: Option<u64>, now: u64) {
    let rate = RATE.load(Ordering::Relaxed);
    if rate == 0 {
        return;
    }
    let target = next.unwrap_or(u64::MAX);
    if super::percpu::current().index() != 0 {
        forward(target);
        return;
    }
    if ARMED.swap(target, Ordering::Relaxed) == target {
        return;
    }
    if tick_timer::active() {
        tick_timer::set_deadline(next.map(|deadline| tsc_for(deadline, now)));
        return;
    }
    match next {
        None => lapic::set_initial_count(0),
        Some(deadline) => {
            let ns = deadline.saturating_sub(now).max(MIN_NS);
            lapic::set_initial_count(counts_for(ns, rate));
        }
    }
}

/// An AP's scheduler entry found a deadline: the one deadline timer is the
/// boot CPU's (its APIC timer; an AP's is its tick, S8.3c), so a deadline
/// earlier than the one armed is sent there as this vector, whose handler
/// expires what is due and re-arms for the next. One IPI per earlier
/// deadline; a later one waits for the armed interrupt or a tick.
fn forward(target: u64) {
    if target < ARMED.load(Ordering::Relaxed) {
        lapic::send_fixed(OWNER_APIC.load(Ordering::Relaxed) as u32, VECTOR);
    }
}

/// The deadline timer's interrupt: expire what is due and let a task it woke
/// run (P1.1). While the tick is masked nothing happens: tests and drivers
/// that mask line 0 rely on no scheduling activity at all, and the next
/// unmasked tick re-arms the timer.
///
/// Inside an interrupt window (`irq_window`) it does nothing either: the
/// interrupted syscall may hold the task table (the exit path prints, and
/// the serial drain opens windows, while holding it), and expiry takes that
/// lock, so it would spin forever with interrupts off. The deadline is then
/// honoured when the syscall returns (the window marked it,
/// `task::irqwork`), or else by the next ordinary tick, either of which
/// expires it and re-arms the timer (now idle). With the APIC as the tick,
/// the timer is re-armed for the next tick boundary first, on every path
/// ([`tick_timer::deadline_fired`]).
/// Its IDT entry is `event_timer_gate` (`arch::gsgate`).
extern "C" fn handler(stack: &InterruptStackFrameValue) {
    // The timer is idle now; whatever expiry decides re-arms it.
    ARMED.store(u64::MAX, Ordering::Relaxed);
    lapic::eoi();
    if tick_timer::active() && super::percpu::current().index() == 0 {
        // The one timer is the tick too: re-arm it now (no lock, so safe
        // inside a window too).
        tick_timer::deadline_fired();
    }
    if super::irqchip::is_masked(0) || crate::latency::window::is_open() {
        return;
    }
    // Expiry and the preemption point both take the task table. Interrupted
    // code that holds it broke the #382 rule: say so, do not hang.
    let from_user = super::fault::from_user(stack.code_segment.0 as u64);
    let pc = stack.instruction_pointer.as_u64();
    if crate::task::diag::interrupt_finds_table_held(from_user, pc) {
        return;
    }
    crate::task::expire_due();
    crate::task::preempt_point();
}
