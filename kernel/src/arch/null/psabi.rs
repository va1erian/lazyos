//! The processor-specific ABI every program on this CPU shares. The values
//! are plausible placeholders, not any real CPU's.

/// `e_machine` of the programs this CPU runs (`EM_NONE`: none).
pub const ELF_MACHINE: u16 = 0;

/// The loader's refusal of a program for another CPU.
pub const FOREIGN_ELF: &str = "not an ELF for this CPU";

/// Bytes below the stack pointer a signal frame leaves alone.
pub const RED_ZONE: u64 = 0;

/// The stack pointer's alignment at a call.
pub const STACK_ALIGN: u64 = 16;

/// How far past a [`STACK_ALIGN`] boundary the stack pointer is at a
/// function's first instruction.
pub const CALL_BIAS: u64 = 0;

/// The smallest alternate signal stack `sigaltstack` accepts.
pub const MIN_SIGSTACK: u64 = 2048;
