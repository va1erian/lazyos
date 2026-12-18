//! S10 on the page: no interrupt controller and no device lines. The
//! page's input is a ring and a bell (WA3, `input`), read at the tick or
//! when the bell wakes a sleeping Worker, not a line. Every line is absent
//! and stays masked.

/// Lines `0..LINES` exist.
pub const LINES: u8 = 0;

/// Lines the machine's own handlers keep.
pub const RESERVED: u16 = 0;

/// Mask (`true`) or unmask `line`.
#[inline(always)]
pub fn set_masked(_line: u8, _masked: bool) {}

/// Whether `line` is masked.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn is_masked(_line: u8) -> bool {
    true
}

/// Whether a request on `line` while it is masked survives until unmasked.
#[inline(always)]
pub fn masked_keeps_request(_line: u8) -> bool {
    false
}

/// Acknowledge `line`.
///
/// # Safety
///
/// Call from the handler of `line`, once per interrupt.
#[inline(always)]
pub unsafe fn eoi(_line: u8) {}

/// The lines the controller in use may raise spuriously.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn spurious_lines() -> u16 {
    0
}

/// Whether this interrupt on `line` was spurious.
///
/// # Safety
///
/// Call from the handler of `line`, once per interrupt.
#[inline(always)]
pub unsafe fn spurious(_line: u8) -> bool {
    false
}

/// Acknowledge a reserved line with no handler.
///
/// # Safety
///
/// Call from the handler of `line`, once per interrupt.
#[inline(always)]
pub unsafe fn reserved(_line: u8) {}

/// Whether a device is asserting `line` right now.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
#[inline(always)]
pub fn requested(_line: u8) -> bool {
    false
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
pub fn msi_message(_target: MsiTarget, vector: u8) -> MsiMessage {
    MsiMessage {
        address: 0,
        data: u32::from(vector),
    }
}

/// Acknowledge a message interrupt.
#[inline(always)]
pub fn msi_eoi() {}

/// Whether message interrupt `vector` is pending at this CPU.
#[cfg(lazyos_tests)]
pub fn msi_requested(_vector: u8) -> bool {
    false
}
