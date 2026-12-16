//! S1, the interrupt mask: whether this CPU takes interrupts now.
//!
//! The neutral kernel masks and unmasks through these functions and never
//! names the instruction (`docs/arch-abstraction-plan.md`, section 3.2). On
//! x86-64 they are `cli`, `sti`, a read of RFLAGS.IF and `sti; hlt`, inlined
//! so a call costs what the instruction costs.

/// Stop taking interrupts on this CPU.
#[inline(always)]
pub fn disable() {
    x86_64::instructions::interrupts::disable();
}

/// Take interrupts on this CPU again.
#[inline(always)]
pub fn enable() {
    x86_64::instructions::interrupts::enable();
}

/// Whether this CPU takes interrupts now.
#[inline(always)]
pub fn enabled() -> bool {
    x86_64::instructions::interrupts::are_enabled()
}

/// Run `f` with interrupts off, then put the mask back as it was.
#[inline(always)]
pub fn without<R>(f: impl FnOnce() -> R) -> R {
    // Spelled out rather than the `x86_64` crate's `without_interrupts`,
    // which is only `#[inline]`: the mask change must inline into every
    // caller, whatever the optimiser makes of the closure.
    let saved = save();
    let result = f();
    restore(saved);
    result
}

/// Take interrupts and sleep until one arrives, as one step: an interrupt
/// that becomes pending between a check made with interrupts off and this
/// call still ends the sleep (`sti` holds delivery off for one instruction,
/// the `hlt`). Returns with interrupts on.
#[inline(always)]
pub fn wait() {
    x86_64::instructions::interrupts::enable_and_hlt();
}

/// Sleep until the next interrupt without changing the mask. With
/// interrupts off only an NMI or an INIT ends it.
#[inline(always)]
pub fn halt() {
    x86_64::instructions::hlt();
}

/// The mask as [`save`] found it, for [`restore`].
#[must_use = "an unrestored mask leaves interrupts off"]
pub struct Saved(bool);

/// Stop taking interrupts and return the mask as it was.
#[inline(always)]
pub fn save() -> Saved {
    let was = enabled();
    if was {
        disable();
    }
    Saved(was)
}

/// Put the mask back as [`save`] found it.
#[inline(always)]
pub fn restore(saved: Saved) {
    if saved.0 {
        enable();
    }
}

/// Take whatever interrupts are pending, then stop taking them again: the
/// interrupt window of `latency::window`. Called with interrupts off.
///
/// # Safety
///
/// Every handler that can run in the window must be safe against whatever
/// the caller holds; `latency::window::open` is the one caller and states
/// why that holds there.
#[inline(always)]
pub unsafe fn take_pending() {
    // SAFETY: interrupts are on for exactly one instruction (`sti` takes
    // effect after the next one), so every pending interrupt is delivered
    // between the `nop` and the `cli`; the caller vouches for the handlers.
    // No `nomem`: the caller's flag stores before and after must stay on
    // their side.
    unsafe { core::arch::asm!("sti", "nop", "cli", options(nostack)) };
}
