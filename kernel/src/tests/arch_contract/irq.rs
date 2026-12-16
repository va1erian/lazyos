//! S1, the interrupt mask: `save`/`restore` nest, `without` puts back what it
//! found, `wait` returns with interrupts on, and all of it behaves the same
//! from an interrupt handler, where interrupts are already off.

use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use super::{wait_ticks, with_tick};
use crate::arch::irq;

/// What a failed pass found, indexed by the step's number.
const STEPS: [&str; 6] = [
    "on after the outer save",
    "on after the inner save",
    "the inner restore turned interrupts on",
    "`without` left interrupts on",
    "the outer restore did not put the mask back",
    "a handler ran with interrupts on",
];

/// One nested save/restore pass from whatever state the mask is in; an error
/// is the index in [`STEPS`] of the step that found the mask wrong.
fn nest_once() -> Result<(), usize> {
    let before = irq::enabled();
    let outer = irq::save();
    if irq::enabled() {
        return Err(0);
    }
    let inner = irq::save();
    if irq::enabled() {
        return Err(1);
    }
    irq::restore(inner);
    if irq::enabled() {
        return Err(2);
    }
    let inside = irq::without(|| irq::without(irq::enabled) || irq::enabled());
    if inside || irq::enabled() {
        return Err(3);
    }
    irq::restore(outer);
    if irq::enabled() != before {
        return Err(4);
    }
    Ok(())
}

/// Nested saves restore the mask they found, from both starting states.
pub fn save_restore_nests() -> Result<(), String> {
    nest_once().map_err(|e| format!("from off: {}", STEPS[e]))?;
    let on = with_tick(nest_once);
    on.map_err(|e| format!("from on: {}", STEPS[e]))
}

/// `without` turns interrupts off for its body and returns the body's value
/// with the mask as it was, on or off.
pub fn without_restores() -> Result<(), String> {
    let (inside, after) = with_tick(|| (irq::without(irq::enabled), irq::enabled()));
    check!(!inside, "interrupts were on inside `without`");
    check!(after, "`without` from on left interrupts off");
    let value = irq::without(|| 41 + 1);
    check!(value == 42, "`without` returned {value}");
    check!(!irq::enabled(), "`without` from off turned interrupts on");
    Ok(())
}

/// `wait` sleeps until an interrupt (the tick) and returns with interrupts
/// on; the suite's own state goes back to off afterwards.
pub fn wait_returns_enabled() -> Result<(), String> {
    let (before, on, woke) = with_tick(|| {
        irq::disable();
        let before = crate::task::ticks();
        irq::wait();
        (before, irq::enabled(), wait_ticks(1))
    });
    check!(on, "`wait` returned with interrupts off");
    check!(woke, "no tick after `wait`");
    check!(crate::task::ticks() > before, "the clock stood still");
    Ok(())
}

/// Set while the probe should run on the next ticks.
static PROBE_ARMED: AtomicBool = AtomicBool::new(false);
/// Probe passes in interrupt context, and the ones that found the mask wrong.
static PROBE_RUNS: AtomicU64 = AtomicU64::new(0);
static PROBE_FAILS: AtomicU64 = AtomicU64::new(0);
/// The probe's first failure (an index in [`STEPS`]; `usize::MAX`: none).
static PROBE_FIRST: AtomicUsize = AtomicUsize::new(usize::MAX);

/// The tick's probe: a handler runs with interrupts off, and the nested
/// save/restore and `without` must leave them off.
pub(super) fn probe() {
    if !PROBE_ARMED.load(Ordering::Relaxed) {
        return;
    }
    let result = if irq::enabled() { Err(5) } else { nest_once() };
    PROBE_RUNS.fetch_add(1, Ordering::Relaxed);
    if let Err(e) = result {
        PROBE_FAILS.fetch_add(1, Ordering::Relaxed);
        let _ = PROBE_FIRST.compare_exchange(usize::MAX, e, Ordering::Relaxed, Ordering::Relaxed);
    }
}

/// Twenty ticks run the nesting pass inside the timer handler.
pub fn in_interrupt_context() -> Result<(), String> {
    PROBE_RUNS.store(0, Ordering::Relaxed);
    PROBE_FAILS.store(0, Ordering::Relaxed);
    PROBE_FIRST.store(usize::MAX, Ordering::Relaxed);
    PROBE_ARMED.store(true, Ordering::Relaxed);
    let ticked = with_tick(|| wait_ticks(20));
    PROBE_ARMED.store(false, Ordering::Relaxed);
    let runs = PROBE_RUNS.load(Ordering::Relaxed);
    let fails = PROBE_FAILS.load(Ordering::Relaxed);
    check!(ticked, "twenty ticks did not come");
    check!(runs >= 10, "the probe ran {runs} times in twenty ticks");
    check!(
        fails == 0,
        "{fails} of {runs} handler passes failed, first: {}",
        STEPS
            .get(PROBE_FIRST.load(Ordering::Relaxed))
            .unwrap_or(&"?")
    );
    Ok(())
}

/// A million nested passes from off and a hundred thousand from on, with the
/// tick taking interrupts between them.
pub fn soak() -> Result<(), String> {
    for round in 0..1_000_000u32 {
        nest_once().map_err(|e| format!("from off, round {round}: {}", STEPS[e]))?;
    }
    let on = with_tick(|| {
        for round in 0..100_000u32 {
            nest_once().map_err(|e| format!("from on, round {round}: {}", STEPS[e]))?;
        }
        Ok::<(), String>(())
    });
    on?;
    check!(!irq::enabled(), "the soak left interrupts on");
    Ok(())
}
