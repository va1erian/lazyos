//! The PC: the legacy devices every x86 PC has and firmware describes
//! through ACPI (the 8259 PIC, the 8254 PIT, the CMOS clock, the 16550 UART,
//! the ACPI PM timer and the HPET).

pub mod acpi_tables;
pub mod pic;
pub mod pit;
pub mod raw_serial;
pub mod refclock;
pub mod rtc;
