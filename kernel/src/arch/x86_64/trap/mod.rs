//! Traps (S7): the registers a user thread owns ([`UserContext`]), the frame
//! an entry stub saves ([`TrapFrame`]), and the native syscall gate.
//! docs/architecture/portability.md lists what neutral code may name.

mod context;
mod frame;
mod native;

pub use context::{sanitize_flags, UserContext};
pub use frame::TrapFrame;
pub use native::syscall_gate;
