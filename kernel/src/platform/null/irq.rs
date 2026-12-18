//! S10, the interrupt controller, with no lines behind it.

/// Lines `0..LINES` exist.
pub const LINES: u8 = 0;

/// Lines the machine's own handlers keep.
pub const RESERVED: u16 = 0;

/// Mask (`true`) or unmask `line`.
#[inline(always)]
pub fn set_masked(_line: u8, _masked: bool) {
    unimplemented!()
}

/// Whether `line` is masked.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn is_masked(_line: u8) -> bool {
    unimplemented!()
}

/// Whether a request on `line` while it is masked survives until unmasked.
#[inline(always)]
pub fn masked_keeps_request(_line: u8) -> bool {
    unimplemented!()
}

/// Acknowledge `line`.
///
/// # Safety
///
/// Call from the handler of `line`, once per interrupt.
#[inline(always)]
pub unsafe fn eoi(_line: u8) {
    unimplemented!()
}

/// The lines the controller in use may raise spuriously.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn spurious_lines() -> u16 {
    unimplemented!()
}

/// Whether this interrupt on `line` was spurious.
///
/// # Safety
///
/// Call from the handler of `line`, once per interrupt.
#[inline(always)]
pub unsafe fn spurious(_line: u8) -> bool {
    unimplemented!()
}

/// Acknowledge a reserved line with no handler.
///
/// # Safety
///
/// Call from the handler of `line`, once per interrupt.
#[inline(always)]
pub unsafe fn reserved(_line: u8) {
    unimplemented!()
}

/// Whether a device is asserting `line` right now.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn requested(_line: u8) -> bool {
    unimplemented!()
}

/// The CPU message interrupts are sent to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MsiTarget(());

/// What a device writes to raise a message interrupt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MsiMessage {
    pub address: u64,
    pub data: u32,
}

/// The CPU taking device interrupts, as a message target; `None`: this
/// machine takes no messages.
#[inline(always)]
pub fn msi_target() -> Option<MsiTarget> {
    None
}

/// The message that raises `vector` at `target`.
#[inline(always)]
pub fn msi_message(_target: MsiTarget, _vector: u8) -> MsiMessage {
    unimplemented!()
}

/// Acknowledge a message interrupt.
#[inline(always)]
pub fn msi_eoi() {
    unimplemented!()
}

/// Whether message interrupt `vector` is pending at this CPU.
#[cfg(lazyos_tests)]
pub fn msi_requested(_vector: u8) -> bool {
    unimplemented!()
}
