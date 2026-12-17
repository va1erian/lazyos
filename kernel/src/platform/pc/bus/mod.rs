//! S11, PCI configuration access (docs/arch-abstraction-plan.md section
//! 3.2): the device core reads and writes a function's configuration space
//! by bus/device/function and offset, and never learns how. On the PC the
//! first 256 bytes go through configuration mechanism 1 (ports 0xCF8/0xCFC)
//! exactly as before the seam existed; the PCI Express extended space
//! (0x100..0x1000) goes through the ECAM window the ACPI MCFG names, mapped
//! uncached on first use. A board with only ECAM (arm64) implements both
//! halves with it.
//!
//! The dword at `offset & !3` is accessed; a narrower register is the
//! caller's shift (`dev::pci::read16`).

use crate::dev::pci::Address;

pub mod ecam;
pub mod mech1;

/// Bytes of a function's configuration space (the PCI Express size).
pub const SPACE: u16 = 0x1000;

/// Read the configuration dword at `offset` of `address`. Past the space,
/// or in the extended space of a machine without ECAM, it reads all ones,
/// as an absent function does.
#[inline(always)]
pub fn cfg_read(address: Address, offset: u16) -> u32 {
    match u8::try_from(offset) {
        Ok(offset) => mech1::read(address, offset),
        Err(_) => ecam::read(address, offset),
    }
}

/// Write the configuration dword at `offset` of `address`; dropped where
/// [`cfg_read`] reads all ones. The caller owns the meaning of the write.
#[inline(always)]
pub fn cfg_write(address: Address, offset: u16, value: u32) {
    match u8::try_from(offset) {
        Ok(offset) => mech1::write(address, offset, value),
        Err(_) => ecam::write(address, offset, value),
    }
}

/// Whether the extended space (offsets 0x100..0x1000) is reachable.
#[cfg_attr(not(lazyos_tests), allow(dead_code))] // Read by the kernel suite.
pub fn extended() -> bool {
    ecam::present()
}
