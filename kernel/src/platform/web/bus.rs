//! S11 on the page: no PCI bus (5.2: `devd` sees an empty bus), so every
//! function reads absent.

use crate::dev::pci::Address;

/// Bytes of a function's configuration space.
pub const SPACE: u16 = 0x1000;

/// Read the configuration dword at `offset` of `address`: all ones, as an
/// absent function reads.
#[inline(always)]
pub fn cfg_read(_address: Address, _offset: u16) -> u32 {
    u32::MAX
}

/// Write the configuration dword at `offset` of `address`: dropped.
#[inline(always)]
pub fn cfg_write(_address: Address, _offset: u16, _value: u32) {}

/// Whether the extended space is reachable.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn extended() -> bool {
    false
}
