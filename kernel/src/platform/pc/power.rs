//! The power seam: how the machine resets and turns itself off, once the
//! neutral policy (`process::power`: the capability gate, the filesystem
//! sync, the last log lines) has run. An arm64 board would call PSCI's
//! `SYSTEM_RESET` and `SYSTEM_OFF`; a WebAssembly host would ask its
//! embedder to stop.
//!
//! On the PC a reset is the 8042's reset line, then a triple fault; a
//! power-off is ACPI S5 from the FADT and the DSDT (`acpi_sleep`), then
//! QEMU's fixed ports, then a halt.

use alloc::format;
use alloc::string::String;

use super::acpi_sleep;
use crate::arch::io::{inb, outb, outw};

/// The 8042 status port and its input-buffer-full bit.
const I8042_STATUS: u16 = 0x64;
const I8042_INPUT_FULL: u8 = 1 << 1;
/// How many status reads to wait for the 8042 to take a command.
const I8042_SPINS: u32 = 100_000;
/// Reads of the POST diagnostic port to wait out a stop request (each is a
/// bus cycle of about a microsecond on hardware, a VM exit under a hypervisor).
const SETTLE_READS: u32 = 500_000;

/// How this machine will power off, resolved before anything is written so
/// the log can say it (`describe`) while the serial port still drains.
pub struct OffPlan(Result<acpi_sleep::Plan, String>);

/// Resolve the power-off: on the PC, the ACPI S5 plan or why there is none.
#[cfg_attr(lazyos_tests, allow(dead_code))] // the suite proves the gate only
pub fn off_plan() -> OffPlan {
    OffPlan(acpi_sleep::plan())
}

impl OffPlan {
    /// One log line for the plan.
    #[cfg_attr(lazyos_tests, allow(dead_code))]
    pub fn describe(&self) -> String {
        match &self.0 {
            Ok(plan) => format!("ACPI S5 {}", plan.describe()),
            Err(why) => format!("no ACPI S5: {why}"),
        }
    }
}

/// Reset the machine.
///
/// # Safety
/// Stops everything: only for an authorized reboot (a `CAP_SYS_ADMIN`
/// caller, or the watchdog acting for one), with interrupts off and the
/// filesystems synced.
#[cfg_attr(lazyos_tests, allow(dead_code))]
pub unsafe fn reset() -> ! {
    // SAFETY: port I/O on the 8042 controller. Waiting for its input buffer
    // to drain, then 0xFE to the command port, pulses the CPU reset line: the
    // standard PC reset, reached only under this function's contract.
    unsafe {
        for _ in 0..I8042_SPINS {
            if inb(I8042_STATUS) & I8042_INPUT_FULL == 0 {
                break;
            }
        }
        outb(I8042_STATUS, 0xFE);
    }
    settle();
    // No 8042 (a legacy-free machine) or it ignored us: a triple fault resets
    // every x86 CPU.
    crate::serial_println!("power: 8042 reset ignored; forcing a triple fault");
    triple_fault()
}

/// Turn the machine off with `plan`; halts if nothing worked.
///
/// # Safety
/// As [`reset`]: an authorized power-off, interrupts off, filesystems
/// synced.
#[cfg_attr(lazyos_tests, allow(dead_code))]
pub unsafe fn power_off(plan: OffPlan) -> ! {
    if let Ok(plan) = &plan.0 {
        // SAFETY: this function's contract; the plan names only registers
        // the FADT describes, in I/O or mapped memory space.
        unsafe { plan.enter() };
        settle();
        crate::serial_println!("power: ACPI S5 did not power off");
    }
    // SAFETY: these ports only exist on virtual machines: 0x604 is QEMU's ACPI
    // PM1a control (SLP_TYP=S5|SLP_EN) and 0xB004 the older Bochs/QEMU one; on
    // hardware without them the writes are ignored and we fall through to
    // halting. Reached only under this function's contract.
    unsafe {
        outw(0x604, 0x2000);
        outw(0xB004, 0x2000);
    }
    settle();
    crate::serial_println!("power: no ACPI power-off; it is now safe to turn the machine off");
    crate::halt()
}

/// Reset the CPU by faulting with no usable IDT: the #BP cannot be delivered,
/// the resulting #DF cannot either, and the third fault is a shutdown cycle,
/// which the chipset turns into a reset.
#[cfg_attr(lazyos_tests, allow(dead_code))]
fn triple_fault() -> ! {
    use x86_64::structures::DescriptorTablePointer;
    use x86_64::VirtAddr;
    let empty = DescriptorTablePointer {
        limit: 0,
        base: VirtAddr::new(0),
    };
    // SAFETY: interrupts are off and the machine is being reset on purpose:
    // loading an empty IDT and raising an exception is the reset itself. The
    // pointer is a valid (if empty) descriptor; nothing runs afterwards.
    unsafe {
        x86_64::instructions::tables::lidt(&empty);
        core::arch::asm!("int3", options(nomem, nostack));
    }
    crate::halt()
}

/// Give a reset or power-off request time to take effect before falling back.
/// A hypervisor acts on the port write asynchronously: without this pause the
/// fallback (and its log line) would run before the VM had stopped.
#[cfg_attr(lazyos_tests, allow(dead_code))]
fn settle() {
    for _ in 0..SETTLE_READS {
        // SAFETY: port 0x80 is the POST diagnostic port; reading it has no
        // effect beyond the bus cycle.
        unsafe { inb(0x80) };
    }
}
