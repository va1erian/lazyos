//! The Linux personality's ABI on the `null` CPU (stage A9): every item the
//! neutral handlers take from an ABI backend, with no CPU's Linux behind
//! it. Nothing here runs; it exists so the neutral Linux handlers
//! type-check on a target without a backend (`arch::null`).

use alloc::string::String;

use crate::arch::fpu::FpState;
use crate::arch::trap::UserContext;
use crate::process::linux::stat::Attrs;

/// `uname`'s machine field.
pub(crate) const MACHINE: &str = "none";
/// `futex`'s syscall number.
pub(crate) const FUTEX: u64 = u64::MAX;
/// `O_DIRECTORY` as this CPU's Linux spells it.
pub(crate) const O_DIRECTORY: u64 = 0o200000;
/// `O_NOFOLLOW` as this CPU's Linux spells it.
pub(crate) const O_NOFOLLOW: u64 = 0o400000;
/// The signal frame's size.
pub(crate) const FRAME_SIZE: u64 = 512;
/// How far below the frame `rt_sigreturn`'s stack pointer is.
pub(crate) const SIGRETURN_SP_OFFSET: u64 = 0;

/// Where `encode` put the frame's parts.
pub(crate) struct Encoded {
    /// The `siginfo_t`.
    pub(crate) info: u64,
    /// The `ucontext_t`.
    pub(crate) ucontext: u64,
}

/// Run Linux syscall `nr`.
pub(crate) fn dispatch(_nr: u64, _args: [u64; 6]) -> u64 {
    unimplemented!()
}

/// Whether syscall `nr` restarts after a handler with `SA_RESTART`.
pub(crate) fn restartable(_nr: u64) -> bool {
    unimplemented!()
}

/// The flags of a send-like syscall `nr`, if it is one.
pub(crate) fn send_flags(_nr: u64, _args: [u64; 6]) -> Option<u64> {
    unimplemented!()
}

/// Syscall `nr`'s name, for traces.
pub(crate) fn syscall_name(_nr: u64) -> &'static str {
    "?"
}

/// `/proc/cpuinfo`.
pub(crate) fn cpuinfo() -> String {
    unimplemented!()
}

/// Fill a `struct stat` at `buf`.
pub(in crate::process::linux) fn fill_stat(_buf: u64, _attrs: &Attrs) {
    unimplemented!()
}

/// Read one `struct epoll_event` at `ptr`.
pub(crate) fn read_epoll_event(_ptr: u64) -> (u32, u64) {
    unimplemented!()
}

/// Write `ready` as `struct epoll_event`s at `ptr`; the bytes written.
pub(crate) fn write_epoll_events(_ptr: u64, _ready: &[(u32, u64)]) -> u64 {
    unimplemented!()
}

/// The FP image's size in a signal frame.
pub(crate) fn fp_frame_size() -> u64 {
    unimplemented!()
}

/// Read the FP image a signal frame points at.
pub(crate) fn read_fpstate(_ptr: u64) -> Option<FpState> {
    unimplemented!()
}

/// Write the signal frame at `frame`.
pub(crate) fn encode(
    _frame: u64,
    _fp_addr: u64,
    _regs: &UserContext,
    _restorer: u64,
    _masks: (u64, u64),
    _fp: &FpState,
) -> Encoded {
    unimplemented!()
}

/// Read the signal frame at `frame` back: the registers and the mask.
pub(crate) fn decode(_frame: u64) -> Option<(UserContext, u64)> {
    unimplemented!()
}

/// The FP image pointer the frame at `frame` holds.
pub(crate) fn fpstate_pointer(_frame: u64) -> Option<u64> {
    unimplemented!()
}
