//! What a native program asks of its CPU itself, without the kernel: the
//! cycle counter a benchmark reads around a call, and the deliberate faults
//! `faultprobe` raises. One backend per CPU (`arch/x86_64.rs` today), so the
//! programs name no instruction (stage A8 of docs/arch-abstraction-plan.md).

#[cfg(target_arch = "x86_64")]
#[path = "arch/x86_64.rs"]
mod cpu;

pub use cpu::{cycles, divide_by_zero, privileged_instruction, undefined_instruction};
