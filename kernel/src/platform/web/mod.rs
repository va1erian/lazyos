//! The page a WebAssembly kernel runs in (stage WA1b of
//! docs/arch-abstraction-plan.md 5.2): the host's console, clocks and
//! entropy (`host`), a memory map carved from the linear memory
//! (`handoff`), and no devices: no interrupt lines, an empty bus, and of
//! port I/O only the console's UART, which `pio` stands in for so the
//! kernel's serial path runs unchanged. Built with `arch::wasm`.

pub mod bus;
pub mod handoff;
pub mod host;
pub mod irq;
pub mod pio;
pub mod power;

/// Bring up the machine's own devices: there are none.
pub fn init() {}

/// What a poll point drains even where no interrupt window may open.
#[inline]
pub fn window_poll() {}

/// What the boot CPU's tick polls on the machine.
#[inline]
pub fn tick_poll() {}

/// S2: the host's wall clock, in Unix seconds (UTC).
pub fn wall_clock() -> Option<i64> {
    Some(host::wall_clock())
}

/// The host's clock is not ours to set.
pub fn set_wall_clock(_unix: i64) {}

/// The console UART (`pio`'s stand-in), configured.
pub struct ConsoleUart;

/// Hand over the console UART at port `base`.
///
/// # Safety
///
/// As the PC's: a UART must answer at `base` (`pio` makes COM1's).
pub unsafe fn console_uart(_base: u16) -> ConsoleUart {
    ConsoleUart
}
