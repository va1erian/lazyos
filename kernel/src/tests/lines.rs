//! The interrupt lines of a suite that runs with interrupts on: every line
//! of the interrupt controller masked, the tick running or held, and all of
//! it put back afterwards. The tick is the timer seam's (`arch::timer`), not
//! a line number, so the suites do not know which line (or which timer)
//! ticks on this machine.

use crate::arch::timer;
use crate::platform::irq as chip;

/// The masks and the tick's hold as they were, to put back.
pub(in crate::tests) struct Quiet {
    /// Bit `n`: line `n` was masked.
    saved: u64,
    held: bool,
}

impl Quiet {
    /// Mask every line; the tick runs when `tick`, else it is held too.
    pub(in crate::tests) fn new(tick: bool) -> Quiet {
        const { assert!(chip::LINES as u32 <= u64::BITS) };
        let saved = (0..chip::LINES)
            .filter(|&line| chip::is_masked(line))
            .fold(0u64, |bits, line| bits | 1 << line);
        let held = timer::tick_held();
        for line in 0..chip::LINES {
            chip::set_masked(line, true);
        }
        timer::set_tick_held(!tick);
        Quiet { saved, held }
    }

    /// Put every mask and the tick's hold back.
    pub(in crate::tests) fn restore(self) {
        for line in 0..chip::LINES {
            chip::set_masked(line, self.saved & (1 << line) != 0);
        }
        timer::set_tick_held(self.held);
    }
}

/// Run `body` with interrupts on, every line masked and the tick running
/// (held when `!tick`), restoring the lines and `IF=0` afterwards.
pub(in crate::tests) fn with_tick<T>(tick: bool, body: impl FnOnce() -> T) -> T {
    let quiet = Quiet::new(tick);
    crate::arch::irq::enable();
    let result = body();
    crate::arch::irq::disable();
    quiet.restore();
    result
}
