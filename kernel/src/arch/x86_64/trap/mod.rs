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

/// The vector a device line's interrupt arrives on is this plus the line
/// (the remapped 8259's and the I/O APIC's alike, `irqchip::VECTOR_BASE`).
pub const LINE_VECTOR_BASE: u64 = super::irqchip::VECTOR_BASE as u64;

/// Whether the IDT entry for `vector` is present.
pub fn vector_present(vector: u64) -> bool {
    let idtr = x86_64::instructions::tables::sidt();
    if vector * 16 + 15 > u64::from(idtr.limit) {
        return false;
    }
    let entry = idtr.base.as_u64() + vector * 16;
    // SAFETY: `entry` lies inside the loaded IDT (limit checked above), which is
    // leaked and never freed; an entry is two naturally aligned u64 words.
    let word = unsafe { core::ptr::read_volatile(entry as *const u64) };
    // Bit 47 of the low word is the gate's present bit.
    word & (1 << 47) != 0
}
