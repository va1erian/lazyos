//! S11, port I/O: this machine has none (rule 2 of the plan's section 3.2,
//! a capability neutral code tests). Every access is `unimplemented!()`.

/// Whether the machine has port I/O.
pub const AVAILABLE: bool = false;

/// Read a byte from `port`.
///
/// # Safety
///
/// As the PC's: the caller owns the port.
#[inline(always)]
pub unsafe fn inb(_port: u16) -> u8 {
    unimplemented!()
}

/// Write a byte to `port`.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn outb(_port: u16, _value: u8) {
    unimplemented!()
}

/// Read a word from `port`.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn inw(_port: u16) -> u16 {
    unimplemented!()
}

/// Write a word to `port`.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn outw(_port: u16, _value: u16) {
    unimplemented!()
}

/// Read a dword from `port`.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn inl(_port: u16) -> u32 {
    unimplemented!()
}

/// Write a dword to `port`.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn outl(_port: u16, _value: u32) {
    unimplemented!()
}

/// A string read stopped by a fault.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Aborted;

/// Read `buf.len() / 2` words from `port` into `buf`.
///
/// # Safety
///
/// As [`inb`].
#[inline(always)]
pub unsafe fn insw_bytes(_port: u16, _buf: &mut [u8]) -> Result<(), Aborted> {
    unimplemented!()
}
