//! The PIT channel-2 window (`platform::pit::count_window`) the APIC timer
//! is calibrated against on a PC with no PM timer and no HPET: it lasts what
//! it says, it measures another clock correctly, and it gives the speaker
//! gate back as it found it.

use super::*;
use crate::arch::io::inb;
use crate::platform::pit;

/// The gate and speaker-data bits of port 0x61.
const GATE_BITS: u8 = 0x03;
/// What the window is programmed for: 50 ms, to the PIT's resolution.
const WINDOW_NS: core::ops::RangeInclusive<u64> = 49_990_000..=50_010_000;
/// A vCPU the host did not run stretches a window; it cannot shorten one.
const SLOWEST_NS: u64 = 1_000_000_000;

/// One window against the TSC clock. Returns the TSC's view of its length
/// when the TSC is calibrated.
fn one_window() -> Result<Option<u64>, String> {
    // SAFETY: reading port 0x61 has no side effect.
    let gate = unsafe { inb(0x61) } & GATE_BITS;
    // SAFETY: the suite runs with interrupts off, and nothing else uses PIT
    // channel 2 after boot (no beep is playing in a test image).
    let window = unsafe {
        pit::count_window(|| crate::arch::time::cycles_to_ns(crate::arch::time::cycles()))
    };
    // SAFETY: as above.
    let after = unsafe { inb(0x61) } & GATE_BITS;
    check!(after == gate, "port 0x61 left at {after:#x}, was {gate:#x}");
    let (start, end, ns) = window.ok_or("the channel-2 count never ran out")?;
    check!(WINDOW_NS.contains(&ns), "the window claims {ns} ns");
    Ok(start.zip(end).map(|(start, end)| end.saturating_sub(start)))
}

fn alive() -> Result<bool, String> {
    let alive = info()?.pit == PitVerdict::Alive;
    if !alive {
        crate::trace::test!("timer_pit_window:INFO:the PIT does not count; skipped");
    }
    Ok(alive)
}

/// A window is 50 ms long by the TSC too, within what a slow host allows.
pub fn window_times_the_tsc() -> Result<(), String> {
    if !alive()? {
        return Ok(());
    }
    let Some(measured) = one_window()? else {
        crate::trace::test!("timer_pit_window_times_the_tsc:INFO:no TSC rate; length only");
        return Ok(());
    };
    check!(
        (WINDOW_NS.start() * 9 / 10..=SLOWEST_NS).contains(&measured),
        "the TSC saw {measured} ns across a 50 ms window"
    );
    Ok(())
}

/// Sixteen windows back to back: each one completes, none is short, and the
/// gate is restored every time (a leaked gate bit would cut the next count).
pub fn window_soak() -> Result<(), String> {
    if !alive()? {
        return Ok(());
    }
    for round in 0..16u32 {
        if let Some(measured) = one_window().map_err(|e| format!("round {round}: {e}"))? {
            check!(
                measured >= WINDOW_NS.start() * 9 / 10,
                "round {round}: the TSC saw only {measured} ns"
            );
        }
    }
    Ok(())
}
