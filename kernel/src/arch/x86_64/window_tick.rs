//! The tick inside an interrupt window (`latency::window`): `timer_isr`
//! (`task::switch`) calls [`window_tick`] instead of `schedule` while this
//! CPU's window flag is set.

use core::sync::atomic::Ordering;

/// IRQ0 inside a window. Keeps the clock exact and the i8042 drained;
/// expiry waits for the syscall's return (`task::irqwork`), the tick's
/// charge for the next scheduler entry (`latency::window::take_uncharged`).
#[no_mangle]
extern "C" fn window_tick() {
    if super::timer::stale_tick() {
        // An APIC tick latched before the tick was masked: acknowledged
        // there, and no tick for the kernel (as in `schedule`).
        return;
    }
    // Only the boot CPU's tick is the clock (S8.3c, `task::schedule`); an
    // AP's is one period of its own accounting.
    let boot = crate::arch::cpu::id() == 0;
    let periods = if boot {
        let periods = super::time::periods_since_last();
        super::idt::TICKS.fetch_add(periods, Ordering::Relaxed);
        periods
    } else {
        1
    };
    crate::latency::window::count_tick(periods);
    // SAFETY: called only from `timer_isr`, i.e. in the tick handler (PIT
    // IRQ0 or the local APIC timer) with the tick in service, once.
    unsafe { super::timer::end_of_tick() };
    if boot {
        crate::platform::window_poll();
    }
}
