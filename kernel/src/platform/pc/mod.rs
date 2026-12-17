//! The PC: the legacy devices every x86 PC has and firmware describes
//! through ACPI (the 8259 PIC, the 8254 PIT, the CMOS clock, the 16550 UART,
//! the ACPI PM timer and the HPET).

pub mod acpi_tables;
pub mod irq;
pub mod pic;
pub mod pit;
pub mod raw_serial;
pub mod refclock;
pub mod rtc;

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
