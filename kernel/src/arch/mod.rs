//! Architecture-specific setup: interrupts, PIC, the tick (PIT or local APIC).

pub mod acpi_tables;
pub mod clock;
pub mod cpu;
pub mod cpufreq;
pub mod event_timer;
pub mod fault;
pub mod fault_report;
pub mod fault_storm;
pub mod gdt;
pub mod gsgate;
pub mod idt;
pub mod io;
pub mod ioapic;
pub mod irq_stubs;
pub mod irq_window;
pub mod irqchip;
pub mod irqoff;
pub mod kernel_fault_report;
pub mod lapic;
pub mod linux;
pub mod msi_stubs;
pub mod msr;
pub mod nmi;
pub mod pagewalk;
pub mod percpu;
pub mod pic;
#[cfg(lazyos_tests)]
pub mod probe;

pub mod raw_serial;
pub mod refclock;
pub mod rtc;
pub mod smp;
pub mod spurious_fault;
pub mod string_io;
pub mod tick_timer;
pub mod timer;
pub mod timer_cal;

/// Initialise interrupt hardware and load the IDT.
pub fn init() {
    cpu::init();
    crate::serial_println!(
        "HW:CPU:fpu xsave_mask={:#x} area={} mxcsr_mask={:#x}",
        cpu::xsave_mask(),
        if cpu::xsave_mask() != 0 {
            cpu::XSAVE_AREA_SIZE
        } else {
            512
        },
        cpu::mxcsr_mask()
    );
    gdt::init();
    idt::init_hardware();
    linux::init();
    // Probe the controller first (`HW:I8042:PRESENT`/`ABSENT`); it enables
    // the mouse when an auxiliary port answers. Only a controller that is
    // there gets its bytes collected outside IRQ1/IRQ12 (`input::ps2`): a
    // floating bus reads 0xFF forever.
    crate::input::i8042::init();
    if crate::input::i8042::present() {
        crate::input::ps2::enable();
    }
    // After `init_hardware`: the TSC is calibrated by the tick's setup.
    cpufreq::report_boot();
}
