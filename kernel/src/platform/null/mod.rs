//! The `null` machine: every seam the facade exports, with no board behind
//! it (stage A9 of docs/arch-abstraction-plan.md). Built with `arch::null`
//! on every target but x86-64, so the neutral kernel type-checks there
//! (`tools/arch/check_targets.py`). Nothing here runs.

pub mod bus;
pub mod handoff;
pub mod irq;
pub mod pio;
pub mod power;

/// Bring up the machine's own devices, once the CPU's interrupt hardware is.
pub fn init() {
    unimplemented!()
}

/// What a poll point drains even where no interrupt window may open.
#[inline]
pub fn window_poll() {}

/// What the boot CPU's tick polls on the machine.
#[inline]
pub fn tick_poll() {}

/// S2: the machine's battery-backed wall clock, in Unix seconds (UTC).
pub fn wall_clock() -> Option<i64> {
    None
}

/// Whether [`framebuffer_written`] wants to hear of writes: no, the screen
/// scans the framebuffer out itself (`gfx` skips the call and its sums).
pub const FRAMEBUFFER_DAMAGE: bool = false;

/// The framebuffer bytes `[start, end)` were written (`gfx`): never called
/// here ([`FRAMEBUFFER_DAMAGE`]).
#[inline(always)]
pub fn framebuffer_written(_start: usize, _end: usize) {}

/// Store `unix` seconds in the machine's wall clock, best effort.
pub fn set_wall_clock(_unix: i64) {}

/// The console UART, configured (`serial`).
pub struct ConsoleUart;

/// Configure the console UART at port `base` and hand it over.
///
/// # Safety
///
/// As the PC's: a UART must answer at `base`.
pub unsafe fn console_uart(_base: u16) -> ConsoleUart {
    unimplemented!()
}
