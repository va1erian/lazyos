//! S2, time: the cycle counter only goes forward, its calibration agrees
//! with the tick, and the monotonic clock never goes back.

use super::{wait_ticks, with_tick};
use crate::arch::time;
use alloc::format;
use alloc::string::String;

/// Ten thousand reads in a row never decrease (one CPU, no migration).
pub fn cycles_never_go_back() -> Result<(), String> {
    let mut last = time::cycles();
    for read in 0..10_000u32 {
        let now = time::cycles();
        check!(now >= last, "read {read}: {now} after {last}");
        last = now;
    }
    Ok(())
}

/// Over five ticks the counter, converted with its calibration, measures
/// what the monotonic clock does to within two ticks either way. The clock
/// is anchored to the ticks and capped inside the current one, so it is a
/// tick off at most on hardware; an emulated CPU (TCG on a loaded CI
/// runner) delivers a tick late or two in a burst, which moves the clock a
/// whole tick against the counter (seen: 40 ms of cycles for 50 ms of ticks).
pub fn cycles_agree_with_ticks() -> Result<(), String> {
    if time::cycles_per_tick() == 0 {
        crate::trace::test!("arch_time_cycles_agree_with_ticks:INFO:uncalibrated; skipped");
        return Ok(());
    }
    let (ticked, cycles, mono) = with_tick(|| {
        let (c0, m0) = (time::cycles(), time::monotonic_ns());
        let ticked = wait_ticks(5);
        (ticked, time::cycles() - c0, time::monotonic_ns() - m0)
    });
    check!(ticked, "five ticks did not come");
    let ns = time::cycles_to_ns(cycles).ok_or("calibrated, yet no conversion")?;
    let slack = 2 * 10_000_000;
    check!(
        ns + slack >= mono && ns <= mono + slack,
        "{cycles} cycles are {ns} ns, the monotonic clock moved {mono} ns"
    );
    check!(
        time::cycles_to_ns(time::cycles()).is_some(),
        "calibrated, yet no raw reading in nanoseconds"
    );
    Ok(())
}

/// A hundred thousand monotonic reads with the tick running never go back.
pub fn monotonic_soak() -> Result<(), String> {
    with_tick(|| {
        let mut last = time::monotonic_ns();
        for read in 0..100_000u32 {
            let now = time::monotonic_ns();
            check!(now >= last, "read {read}: {now} ns after {last} ns");
            last = now;
        }
        Ok(())
    })
}
