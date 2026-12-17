//! x86-64: descriptor tables, interrupts and exceptions, the local APIC and
//! I/O APIC, the tick, per-CPU state and SMP bring-up.

mod addr;
pub mod aspace;
pub mod cpu;
pub mod cpufreq;
pub mod event_timer;
pub mod exec;
pub mod fault;
pub mod fault_report;
pub mod fault_storm;
pub mod fpu;
pub mod gdt;
pub mod gsgate;
mod hwrand;
mod identity;
pub mod idt;
pub mod io;
pub mod ioapic;
pub mod irq;
pub mod irq_stubs;
pub mod irqchip;
pub mod kernel_fault_report;
pub mod lapic;
pub mod layout;
pub mod linux;
mod linux_frame;
pub mod msi_stubs;
pub mod msr;
pub mod nmi;
pub mod pagewalk;
pub mod percpu;
#[cfg(lazyos_tests)]
pub mod probe;
pub mod psabi;
mod segs;

pub mod smp;
pub mod spurious_fault;
pub mod string_io;
pub mod tick_source;
pub mod tick_timer;
pub mod time;
pub mod timer;
pub mod timer_cal;
pub mod tls;
pub mod trap;
mod window_tick;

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
