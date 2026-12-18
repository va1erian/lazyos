//! S1 on WebAssembly: nothing can interrupt a Worker, so the mask is a word
//! the kernel keeps for itself, and "interrupts" are what the backend
//! delivers at the points where a CPU would take them: the tick, when the
//! mask opens and a period has passed (`gates::tick_if_due`). Exclusion
//! between Workers is the SMP kernel's own locking (5.2), not this mask.

use core::sync::atomic::{AtomicBool, Ordering};

/// Whether this CPU takes interrupts now.
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Stop taking interrupts on this CPU.
#[inline(always)]
pub fn disable() {
    ENABLED.store(false, Ordering::Relaxed);
}

/// Take interrupts on this CPU again: a tick that came due meanwhile is
/// taken now, as a CPU takes a pending interrupt the moment it unmasks.
#[inline(always)]
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
    super::gates::tick_if_due();
}

/// Open the mask without delivering anything: the end of a tick, whose
/// handler ran with it closed.
pub(super) fn reopen() {
    ENABLED.store(true, Ordering::Relaxed);
}

/// Whether this CPU takes interrupts now.
#[inline(always)]
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Run `f` with interrupts off, then put the mask back as it was.
#[inline(always)]
pub fn without<R>(f: impl FnOnce() -> R) -> R {
    let saved = save();
    let result = f();
    restore(saved);
    result
}

/// Take interrupts and sleep until one arrives, as one step: the next tick.
#[inline(always)]
pub fn wait() {
    ENABLED.store(true, Ordering::Relaxed);
    super::gates::sleep_to_tick();
}

/// Sleep until the next interrupt without changing the mask. With the mask
/// closed nothing can ever come (a Worker has no NMI either): that halt is
/// the end of the run, so the host is told and stops the Worker.
#[inline(always)]
pub fn halt() {
    if enabled() {
        super::gates::sleep_to_tick();
    } else {
        crate::platform::host::finish(HALTED);
    }
}

/// The exit code of a halt with the mask closed (a panic, the suite's end).
const HALTED: u32 = 2;

/// The mask as [`save`] found it, for [`restore`].
#[must_use = "an unrestored mask leaves interrupts off"]
pub struct Saved(bool);

/// Stop taking interrupts and return the mask as it was.
#[inline(always)]
pub fn save() -> Saved {
    let saved = Saved(enabled());
    disable();
    saved
}

/// Put the mask back as [`save`] found it.
#[inline(always)]
pub fn restore(saved: Saved) {
    if saved.0 {
        enable();
    }
}

/// Take the interrupts pending now, then mask again (`latency::window`):
/// a tick that came due is counted, as the window's tick does.
///
/// # Safety
///
/// Only where a handler may run.
#[inline(always)]
pub unsafe fn take_pending() {
    super::gates::window_tick_if_due();
}
