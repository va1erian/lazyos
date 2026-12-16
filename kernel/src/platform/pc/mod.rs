//! The PC: the legacy devices every x86 PC has and firmware describes
//! through ACPI (the 8259 PIC, the 8254 PIT, the CMOS clock, the 16550 UART,
//! the ACPI PM timer and the HPET).

pub mod acpi_tables;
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
