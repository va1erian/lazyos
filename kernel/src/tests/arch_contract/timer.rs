//! The timer seam: holding the tick stops it and releasing it starts it
//! again, and disarming the deadline timer never stops the tick (on a
//! machine whose one timer serves both, `None` must leave the next tick
//! boundary armed).

use super::{wait_ticks, with_tick};
use crate::arch::{irq, time, timer};
use alloc::format;
use alloc::string::String;

/// Spin with interrupts as they are for `periods` tick periods of cycles.
fn spin_periods(periods: u64) {
    let start = time::cycles();
    let span = time::cycles_per_tick().saturating_mul(periods);
    while time::cycles().wrapping_sub(start) < span {
        core::hint::spin_loop();
    }
}

/// With interrupts on, a held tick does not come for three periods (a tick
/// already raised when it was held is dropped, `stale_tick`), and a
/// released one comes again; `tick_held` reports both states.
pub fn hold_stops_the_tick() -> Result<(), String> {
    if time::cycles_per_tick() == 0 {
        crate::trace::test!("arch_timer_hold_stops_the_tick:INFO:uncalibrated; skipped");
        return Ok(());
    }
    with_tick(|| {
        check!(!timer::tick_held(), "released, yet reported held");
        check!(wait_ticks(2), "the released tick did not come");
        timer::set_tick_held(true);
        let held = timer::tick_held();
        let before = crate::task::ticks();
        spin_periods(3);
        let ticked = crate::task::ticks() - before;
        timer::set_tick_held(false);
        check!(held, "held, yet reported released");
        check!(ticked == 0, "{ticked} ticks came while the tick was held");
        check!(wait_ticks(2), "the tick did not come back after release");
        Ok(())
    })
}

/// Disarming the deadline timer, or arming it for a deadline already due,
/// leaves the tick running.
pub fn disarm_keeps_the_tick() -> Result<(), String> {
    with_tick(|| {
        irq::without(|| {
            let now = time::monotonic_ns();
            timer::program_deadline(Some(now), now);
            timer::program_deadline(None, now);
        });
        check!(
            wait_ticks(3),
            "the tick stopped after the deadline timer was disarmed"
        );
        Ok(())
    })
}

/// Fifty thousand arm and disarm calls inside one tick period, the tick
/// held and released every thousand, then the tick still comes, a held
/// state is restored and the timer reports the same availability.
pub fn soak() -> Result<(), String> {
    let available = timer::deadline_available();
    let held = timer::tick_held();
    irq::without(|| {
        for round in 0..50_000u64 {
            let now = time::monotonic_ns();
            let next = (round % 3 != 0).then(|| now + 20_000 + (round % 17) * 50_000);
            timer::program_deadline(next, now);
            if round % 1000 == 999 {
                timer::set_tick_held(round % 2000 == 999);
            }
        }
        timer::program_deadline(None, time::monotonic_ns());
    });
    let ticked = with_tick(|| wait_ticks(3));
    timer::set_tick_held(held);
    check!(ticked, "the tick did not come after the soak");
    check!(
        timer::tick_held() == held,
        "the tick's held state was not restored"
    );
    check!(
        timer::deadline_available() == available,
        "the deadline timer's availability changed: {available} -> {}",
        timer::deadline_available()
    );
    Ok(())
}
