//! S11, port I/O as a machine capability (docs/arch-abstraction-plan.md
//! section 3.2, rule 2): a machine either has an I/O port space or it does
//! not, and code that needs one tests [`AVAILABLE`] (a `const`, so the test
//! costs nothing) rather than failing to build. Drivers of devices that
//! exist only with ports (the ATA task file, legacy virtio, the Bochs VBE
//! registers, the i8042, the 16550) call these; an arm64 board has no port
//! space, sets `AVAILABLE` to `false` and gives these functions bodies that
//! are never reached.
//!
//! On the PC every function is an `#[inline(always)]` delegate to the CPU's
//! `in`/`out` instructions (`arch::io`), so a driver's code is unchanged.
//! The safety contract of each is `arch::io`'s: which port, at which width,
//! at which step of the device's protocol is the caller's to know.

use crate::arch::io;

/// Whether this machine has an I/O port space.
pub const AVAILABLE: bool = true;

/// Read one byte from `port`.
///
/// # Safety
/// As `arch::io::inb`.
#[inline(always)]
pub unsafe fn inb(port: u16) -> u8 {
    // SAFETY: the caller's contract is `io::inb`'s.
    unsafe { io::inb(port) }
}

/// Write one byte to `port`.
///
/// # Safety
/// As `arch::io::outb`.
#[inline(always)]
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: the caller's contract is `io::outb`'s.
    unsafe { io::outb(port, value) }
}

/// Read one 16-bit word from `port`.
///
/// # Safety
/// As `arch::io::inw`.
#[inline(always)]
pub unsafe fn inw(port: u16) -> u16 {
    // SAFETY: the caller's contract is `io::inw`'s.
    unsafe { io::inw(port) }
}

/// Write one 16-bit word to `port`.
///
/// # Safety
/// As `arch::io::outw`.
#[inline(always)]
pub unsafe fn outw(port: u16, value: u16) {
    // SAFETY: the caller's contract is `io::outw`'s.
    unsafe { io::outw(port, value) }
}

/// Read one 32-bit dword from `port`.
///
/// # Safety
/// As `arch::io::inl`.
#[inline(always)]
pub unsafe fn inl(port: u16) -> u32 {
    // SAFETY: the caller's contract is `io::inl`'s.
    unsafe { io::inl(port) }
}

/// Write one 32-bit dword to `port`.
///
/// # Safety
/// As `arch::io::outl`.
#[inline(always)]
pub unsafe fn outl(port: u16, value: u32) {
    // SAFETY: the caller's contract is `io::outl`'s.
    unsafe { io::outl(port, value) }
}

/// A string read of `buf.len() / 2` 16-bit words from `port` stopped part
/// way (on the PC a hypervisor's emulation of `rep insw` can, `arch::
/// string_io`); the port data may have been consumed.
pub use crate::arch::string_io::Aborted;

/// Read `buf.len() / 2` 16-bit words from `port` into `buf` in one string
/// transfer.
///
/// # Safety
/// As [`inb`], for every word read. `buf.len()` must be even.
#[inline(always)]
pub unsafe fn insw_bytes(port: u16, buf: &mut [u8]) -> Result<(), Aborted> {
    // SAFETY: the caller's contract is `io::insw_bytes`'s.
    unsafe { io::insw_bytes(port, buf) }
}
