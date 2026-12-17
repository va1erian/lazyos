//! What a native program asks of its CPU itself, without the kernel: the
//! cycle counter a benchmark reads around a call, and the deliberate faults
//! `faultprobe` raises. One backend per CPU (`arch/x86_64.rs`,
//! `arch/wasm32.rs`), so the programs name no instruction (stages A8 and WA2
//! of docs/arch-abstraction-plan.md).

#[cfg(target_arch = "x86_64")]
#[path = "arch/x86_64.rs"]
mod cpu;
#[cfg(target_arch = "wasm32")]
#[path = "arch/wasm32.rs"]
mod cpu;

pub use cpu::{cycles, divide_by_zero, privileged_instruction, undefined_instruction};
