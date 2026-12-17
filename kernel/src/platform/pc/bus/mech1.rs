//! PCI configuration mechanism 1: write the function's register address to
//! port 0xCF8, then move the dword through port 0xCFC. Present on every PC
//! LazyOS boots on; it reaches the first 256 bytes of each function.

use crate::arch::io::{inl, outl};
use crate::dev::pci::Address;

const CONFIG_ADDRESS: u16 = 0xCF8;
const CONFIG_DATA: u16 = 0xCFC;

/// Config mechanism 1 address: enable bit, bus/device/function, register.
fn config_address(address: Address, offset: u8) -> u32 {
    0x8000_0000
        | (u32::from(address.bus) << 16)
        | (u32::from(address.device) << 11)
        | (u32::from(address.function) << 8)
        | u32::from(offset & 0xFC)
}

/// Read a 32-bit configuration register.
#[inline(always)]
pub fn read(address: Address, offset: u8) -> u32 {
    let register = config_address(address, offset);
    // SAFETY: the documented PCI configuration mechanism 1 sequence — write
    // the address register, then read the data register it latches to. Port
    // I/O carries no Rust aliasing hazard (see `arch::io`).
    unsafe {
        outl(CONFIG_ADDRESS, register);
        inl(CONFIG_DATA)
    }
}

/// Write a 32-bit configuration register.
#[inline(always)]
pub fn write(address: Address, offset: u8, value: u32) {
    let register = config_address(address, offset);
    // SAFETY: same mechanism-1 sequence as `read`, writing the latched data
    // register. The caller owns the protocol meaning of the write.
    unsafe {
        outl(CONFIG_ADDRESS, register);
        outl(CONFIG_DATA, value);
    }
}
