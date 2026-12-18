//! S10, the interrupt controller (docs/arch-abstraction-plan.md section
//! 3.2): what the kernel needs from whatever delivers device interrupts.
//!
//! A device interrupt arrives on a *line*, a small neutral number the
//! machine's firmware gives a device (a PCI function's Interrupt Line), or
//! as a *message* a device writes to an address the kernel programs (MSI).
//! The kernel masks and unmasks a line, acknowledges it, asks whether a
//! request that arrives while it is masked survives, and composes the
//! message that sends a vector to the CPU taking device interrupts.
//!
//! On the PC the lines are the sixteen legacy ISA lines, delivered by the
//! 8259 pair or, since issue #616, by the I/O APIC (`arch::irqchip` picks and
//! routes; `arch::ioapic`, `arch::lapic` and `pic` are the chips), and a
//! message is a write to the local APIC's window. An arm64 board would
//! implement these on its GIC: a line is an SPI, `eoi` writes `ICC_EOIR1_EL1`,
//! a level SPI keeps its request while masked, and a message targets the
//! GIC's ITS or `GICD_SETSPI_NSR`. Neutral code names only this module;
//! the PC's chips stay behind it. Every call is an `#[inline(always)]`
//! delegate, so an interrupt handler's path is unchanged.

use super::pic;
use crate::arch::{irqchip, lapic};

/// Lines `0..LINES` exist.
pub const LINES: u8 = irqchip::LINES;

/// Lines the machine's own handlers keep, never a device driver's: on the
/// PC the tick (0), the i8042 keyboard (1) and mouse (12), and the 8259
/// cascade (2).
pub const RESERVED: u16 = (1 << 0) | (1 << 1) | (1 << 2) | (1 << 12);

/// Mask (`true`) or unmask `line`; lines past [`LINES`] are ignored. Safe
/// from an interrupt handler. Line 0 is the tick on the PC: hold the tick
/// through `arch::timer::set_tick_held`, not here.
#[inline(always)]
pub fn set_masked(line: u8, masked: bool) {
    irqchip::set_masked(line, masked);
}

/// Whether `line` is masked (a line that cannot be delivered reads masked).
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn is_masked(line: u8) -> bool {
    irqchip::is_masked(line)
}

/// Whether a request that arrives on `line` while it is masked is still
/// delivered once it is unmasked (a level-triggered line, or a controller
/// that latches edges); the interrupt rate limit holds only such lines.
#[inline(always)]
pub fn masked_keeps_request(line: u8) -> bool {
    irqchip::masked_keeps_request(line)
}

/// Acknowledge the interrupt on `line` at the controller that raised it.
///
/// # Safety
/// Call from the handler of `line`, once per interrupt.
#[inline(always)]
pub unsafe fn eoi(line: u8) {
    // SAFETY: the caller's contract is `irqchip::eoi`'s.
    unsafe { irqchip::eoi(line) }
}

/// Lines (bit per line) on which [`spurious`] can answer yes with the
/// controller in use: on the PC the 8259's IRQ 7 and 15; none on the I/O
/// APIC, whose spurious interrupts use the local APIC's own vector.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn spurious_lines() -> u16 {
    if irqchip::chip() == irqchip::Chip::Pic {
        (1 << 7) | (1 << 15)
    } else {
        0
    }
}

/// Whether an interrupt that arrived on `line` is spurious (no device
/// raised it); if so, whatever the controller needs is acknowledged here
/// and the caller only drops it. On the PC: the 8259's IRQ 7 or 15 when a
/// request vanishes during its acknowledge cycle; a spurious IRQ 15 came
/// through the master's cascade, which gets its EOI, and the slave none.
///
/// # Safety
/// Call from the handler of `line`, once per interrupt.
#[inline(always)]
pub unsafe fn spurious(line: u8) -> bool {
    // SAFETY: called from the handler of `line` (the caller's contract).
    let spurious = unsafe { irqchip::spurious(line) };
    if spurious && line == 15 {
        // SAFETY: the IRQ 15 handler, once: the master saw IRQ 2 in service.
        unsafe { pic::end_of_interrupt_specific(2) };
    }
    spurious
}

/// An interrupt on a [`RESERVED`] line reached the device dispatcher:
/// acknowledge what the controller needs so nothing stays in service. On
/// the PC only the 8259 cascade (line 2) can, as a glitch: it carries no
/// device and cannot be masked. The other reserved lines have their own
/// handlers and never come here; nothing is sent for them.
///
/// # Safety
/// Call from the handler of `line`, once per interrupt.
#[inline(always)]
pub unsafe fn reserved(line: u8) {
    if line == 2 {
        // SAFETY: the IRQ 2 handler, once (the caller's contract).
        unsafe { irqchip::eoi(2) };
    }
}

/// Whether a device is asserting `line` right now, masked or not where the
/// controller can tell.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn requested(line: u8) -> bool {
    irqchip::requested(line)
}

/// The CPU message interrupts are sent to, when the machine can take them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MsiTarget(u8);

/// What a device writes to raise a message interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MsiMessage {
    pub address: u64,
    pub data: u32,
}

/// The CPU taking device interrupts, as a message target; `None` when the
/// machine cannot take messages (PC: no local APIC, or an APIC ID an xAPIC
/// message address cannot name).
#[inline(always)]
pub fn msi_target() -> Option<MsiTarget> {
    lapic::current_mode()?;
    u8::try_from(lapic::id()).ok().map(MsiTarget)
}

/// The message that raises `vector` at `target` (PC: the local APIC's window
/// `0xFEE0_0000` with the APIC ID in bits 12..20, the vector as data, fixed
/// delivery, edge).
#[inline(always)]
pub fn msi_message(target: MsiTarget, vector: u8) -> MsiMessage {
    /// The local APIC's message window.
    const WINDOW: u64 = 0xFEE0_0000;
    MsiMessage {
        address: WINDOW | (u64::from(target.0) << 12),
        data: u32::from(vector),
    }
}

/// Acknowledge a message interrupt, from its vector's handler.
#[inline(always)]
pub fn msi_eoi() {
    lapic::eoi();
}

/// Whether message interrupt `vector` is pending at this CPU, delivered and
/// not yet taken (interrupts off): the suite sees a device's interrupt
/// arrive without servicing it.
#[cfg(lazyos_tests)]
pub fn msi_requested(vector: u8) -> bool {
    lapic::requested(vector)
}
