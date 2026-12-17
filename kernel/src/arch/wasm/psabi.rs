//! The program ABI's CPU facts on WebAssembly (`wasm32`).

/// `e_machine` of an image for this CPU: none, a program is a WebAssembly
/// module, not an ELF (the loader of WA2 reads modules).
pub const ELF_MACHINE: u16 = 0;

/// Why an ELF for another CPU is refused.
pub const FOREIGN_ELF: &str = "not a program for WebAssembly";

/// No red zone: the program's stack is its own memory's business.
pub const RED_ZONE: u64 = 0;

/// The stack alignment the program's ABI keeps (16, as clang's wasm32).
pub const STACK_ALIGN: u64 = 16;

/// No return address on the stack at a call.
pub const CALL_BIAS: u64 = 0;

/// The smallest signal stack.
pub const MIN_SIGSTACK: u64 = 2048;
