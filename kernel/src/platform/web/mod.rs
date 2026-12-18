//! The page a WebAssembly kernel runs in (stage WA1b of
//! docs/arch-abstraction-plan.md 5.2): the host's console, clocks and
//! entropy (`host`), a memory map carved from the linear memory
//! (`handoff`), the screen the page shows and the damage it reads
//! (`screen`) and the page's keyboard and mouse (`input`, stage WA3); no
//! other devices: no interrupt lines, an empty bus, and of port I/O only
//! the console's UART, which `pio` stands in for so the kernel's serial
//! path runs unchanged. Built with `arch::wasm`.

pub mod bus;
pub mod handoff;
pub mod host;
pub mod input;
pub mod irq;
pub mod pio;
pub mod power;
pub mod screen;

/// Bring up the machine's own devices: tell the page where the screen and
/// the input ring are. The page's mouse sends wheel packets.
pub fn init() {
    // The pointer is clamped to the page's screen from the first record,
    // before the display is up.
    crate::input::mouse::set_bounds(handoff::SCREEN_WIDTH as i32, handoff::SCREEN_HEIGHT as i32);
    crate::input::mouse::set_wheel_mode(true);
    screen::announce();
    input::announce();
}

/// What a poll point drains even where no interrupt window may open.
#[inline]
pub fn window_poll() {}

/// What the boot CPU's tick polls on the machine: the page's input a busy
/// CPU did not take when it came (`input`).
#[inline]
pub fn tick_poll() {
    input::drain();
}

/// Whether [`framebuffer_written`] wants to hear of writes: yes, the page
/// copies what changed to its canvas.
pub const FRAMEBUFFER_DAMAGE: bool = true;

/// The framebuffer bytes `[start, end)` were written (`gfx`): the page
/// shows those rows again.
#[inline]
pub fn framebuffer_written(start: usize, end: usize) {
    screen::written(start, end);
}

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
