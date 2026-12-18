//! The PC: the legacy devices every x86 PC has and firmware describes
//! through ACPI (the 8259 PIC, the 8254 PIT, the CMOS clock, the 16550 UART,
//! the ACPI PM timer and the HPET).

pub mod acpi_sleep;
pub mod acpi_tables;
pub mod bus;
pub mod handoff;
pub mod irq;
pub mod pic;
pub mod pio;
pub mod pit;
pub mod power;
pub mod raw_serial;
pub mod refclock;
pub mod rtc;

/// Bring up the machine's own devices, once the CPU's interrupt hardware
/// and the interrupt controller are (`arch::init`): on the PC, probe the
/// i8042 (`HW:I8042:PRESENT`/`ABSENT`), which enables the mouse when an
/// auxiliary port answers and masks lines 1 and 12 when nothing is behind
/// them. Only a controller that is there gets its bytes collected outside
/// IRQ1/IRQ12 (`input::ps2`): a floating bus reads 0xFF forever.
pub fn init() {
    crate::input::i8042::init();
    if crate::input::i8042::present() {
        crate::input::ps2::enable();
    }
}

/// What a poll point drains even where no interrupt window may open (an
/// interrupt handler, unaccounted interrupts-off code), and what the boot
/// CPU's tick drains inside a window: the i8042's 16-byte queue, which
/// overflows if nobody reads it (`input::ps2`). `latency::window` calls it.
#[inline]
pub fn window_poll() {
    crate::input::ps2::service();
}

/// What the boot CPU's tick polls on the machine, before the task table is
/// locked (the keyboard path takes it): on the PC, the i8042 bytes a long
/// syscall collected (`input::ps2`), decoded even if the controller has no
/// IRQ1 pending for them any more. Collected unmarked: decoded right here,
/// not at a syscall return.
#[inline]
pub fn tick_poll() {
    crate::input::ps2::collect();
    crate::input::ps2::dispatch();
}

/// Whether [`framebuffer_written`] wants to hear of writes: no, the screen
/// scans the framebuffer out itself (`gfx` skips the call and its sums).
pub const FRAMEBUFFER_DAMAGE: bool = false;

/// The framebuffer bytes `[start, end)` were written (`gfx`): never called
/// here ([`FRAMEBUFFER_DAMAGE`]).
#[inline(always)]
pub fn framebuffer_written(_start: usize, _end: usize) {}

/// S2: the machine's battery-backed wall clock, in Unix seconds (UTC), or
/// `None` when it is absent or holds an impossible date. On the PC, the CMOS
/// clock. `wallclock` samples it once at boot.
pub fn wall_clock() -> Option<i64> {
    rtc::read_unix()
}

/// Store `unix` seconds in the machine's wall clock, best effort: a clock
/// that cannot be set only means the next boot starts from its old time.
pub fn set_wall_clock(unix: i64) {
    rtc::write_unix(unix);
}

/// The console UART, configured (`serial`). On the PC, a 16550.
pub type ConsoleUart = uart_16550::SerialPort;

/// Configure the console UART at port `base` and hand it over: on the PC,
/// the 16550's line settings and FIFOs (`uart_16550`'s `init`).
///
/// # Safety
/// A UART must answer at `base` (the probe found it), and nothing else may
/// own its registers.
#[inline]
pub unsafe fn console_uart(base: u16) -> ConsoleUart {
    // SAFETY: the caller's contract.
    let mut uart = unsafe { uart_16550::SerialPort::new(base) };
    uart.init();
    uart
}
