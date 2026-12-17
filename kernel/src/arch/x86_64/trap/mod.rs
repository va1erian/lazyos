//! Traps (S7): the registers a user thread owns ([`UserContext`]), the frame
//! an entry stub saves ([`TrapFrame`]), and the native syscall gate.
//! docs/architecture/portability.md lists what neutral code may name.

mod context;
mod frame;
mod native;
pub mod syscall;

pub use context::{sanitize_flags, UserContext, UserRegisters};
pub use frame::TrapFrame;
pub use native::syscall_gate;

/// The code and stack segment selectors a user-mode frame carries, which an
/// x86-64 signal frame records (`sigcontext.cs`, `ss`).
pub fn user_selectors() -> (u16, u16) {
    let selectors = super::gdt::selectors();
    (selectors.user_code, selectors.user_data)
}
