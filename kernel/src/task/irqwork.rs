//! Interrupt work a syscall deferred, run on its way back to user mode.
//!
//! An interrupt window (`latency::window`) only latches: the tick counts,
//! the deadline timer acknowledges, a device line is masked and recorded,
//! the i8042's bytes are collected. Bytes are also collected with no window
//! at all, by the poll points' direct `input::ps2::service` calls. The
//! decoding, the device bottom half and the deadline expiry used to wait for
//! the next ordinary tick, up to a whole period after the syscall returned.
//!
//! A window that opened, or a collection that queued bytes, marks its CPU
//! ([`irq_window::note_deferred`]); the next syscall return on that CPU runs
//! the work here, in the context a tick's prologue has: interrupts off and
//! no lock held. That is normally the latching syscall's own return; one
//! that parked and resumed elsewhere leaves it to that CPU's next return or
//! tick, as do windows of the kernel task's sections. A syscall that latched
//! nothing pays one per-CPU load.

use crate::latency::window;

/// Run what interrupts deferred during this syscall, if anything was. Call
/// at a syscall's return with interrupts off and no lock held, before
/// signals are delivered and before `syscall_return_point`: a timer signal
/// posted or a task woken here is acted on in this same return.
pub fn at_syscall_exit() {
    if !window::take_deferred() {
        return;
    }
    // Device interrupts latched in a window: post them to their drivers.
    crate::dev::intx::service();
    // The i8042's bytes: decoded on the boot CPU only, as by its interrupts
    // and its tick (`input::ps2::dispatch`). Bytes an AP collected wait for
    // the boot CPU's next tick or syscall return.
    if crate::arch::cpu::id() == 0 {
        crate::input::ps2::dispatch();
    }
    // Deadlines and timers that came due while the window's tick could not
    // expire them; this also re-arms the deadline timer. Not while the tick
    // is held: whoever held it holds expiry off, which the deadline
    // timer's handler (`arch::event_timer::handler`) respects too.
    if !crate::arch::timer::tick_held() {
        super::expire_due();
        // The window's ticks are the running task's, and it may go on for long
        // without an entry to the scheduler, which would look.
        if window::has_uncharged() {
            super::schedule::clocks_tick(super::current());
        }
    }
}
