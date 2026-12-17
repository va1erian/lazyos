//! The native personality's ABI on the `null` CPU (stage A9): the signal
//! frame, with no registers behind it. Nothing here runs.

use crate::arch::trap::UserContext;

/// The native signal frame's size.
pub(crate) const FRAME_SIZE: u64 = 64;

/// Write the native signal frame for `sig` at `frame`.
pub(crate) fn encode(_frame: u64, _regs: &UserContext, _sig: u8) {
    unimplemented!()
}

/// Read the native signal frame at `frame` back.
pub(crate) fn decode(_frame: u64) -> (UserContext, u8) {
    unimplemented!()
}
