//! The WebAssembly side of [`crate::arch`]. A program here has no cycle
//! counter and no instruction the machine refuses: the kernel's clock
//! stands in for the one, and the faults end in a trap, which the host
//! reports for the task's Worker (docs/arch-abstraction-plan.md 5.4).

/// The kernel's monotonic clock in nanoseconds, in place of a cycle
/// counter: only differences mean anything (`PERF:clock` names the rate).
#[inline(always)]
pub fn cycles() -> u64 {
    crate::sys::monotonic_ns()
}

/// Nothing is privileged in a WebAssembly program: this returns, as on a
/// CPU that let the instruction through.
#[inline(never)]
pub fn privileged_instruction() {}

/// WebAssembly's divide by zero is a trap that cannot be raised without
/// undefined behaviour in Rust; this raises the trap the module can name
/// (`unreachable`) instead.
#[inline(never)]
pub fn divide_by_zero() {
    core::arch::wasm32::unreachable()
}

/// The undefined instruction: `unreachable`, which traps.
#[inline(never)]
pub fn undefined_instruction() {
    core::arch::wasm32::unreachable()
}
