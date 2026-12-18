//! S1, the interrupt mask, with no CPU behind it.

/// Stop taking interrupts on this CPU.
#[inline(always)]
pub fn disable() {
    unimplemented!()
}

/// Take interrupts on this CPU again.
#[inline(always)]
pub fn enable() {
    unimplemented!()
}

/// Whether this CPU takes interrupts now.
#[inline(always)]
pub fn enabled() -> bool {
    unimplemented!()
}

/// Run `f` with interrupts off, then put the mask back as it was.
#[inline(always)]
pub fn without<R>(f: impl FnOnce() -> R) -> R {
    let saved = save();
    let result = f();
    restore(saved);
    result
}

/// Take interrupts and sleep until one arrives, as one step.
#[inline(always)]
pub fn wait() {
    unimplemented!()
}

/// Sleep until the next interrupt without changing the mask.
#[inline(always)]
pub fn halt() {
    unimplemented!()
}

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

/// Take the interrupts pending now, then mask again (`latency::window`).
///
/// # Safety
///
/// As the x86-64 backend's: only where a handler may run.
#[inline(always)]
pub unsafe fn take_pending() {
    unimplemented!()
}
