//! The `null` CPU: every seam the facade exports, with no CPU behind it
//! (stage A9 of docs/arch-abstraction-plan.md). It is built for every
//! target but x86-64 so that `cargo check -p kernel` on another target
//! (`aarch64-unknown-none`, `wasm32-unknown-unknown`;
//! `tools/arch/check_targets.py`) proves the neutral kernel type-checks
//! with no x86 item in scope. Nothing here runs: a function that would act
//! is `unimplemented!()` (or `loop {}` where it never returns), a type has
//! the shape neutral code needs, and a constant has a plausible value.
//!
//! A real backend (WA1's `wasm`, an `aarch64`) starts from a copy of this
//! directory and fills it in; the facade (`arch/mod.rs`) then picks it by
//! `cfg(target_arch)` ahead of this one.

pub mod aspace;
pub mod cpu;
pub mod exec;
pub mod fpu;
mod gates;
pub mod irq;
pub mod layout;
pub mod psabi;
pub mod smp;
pub mod time;
pub mod timer;
pub mod tls;
pub mod trap;

/// Initialise the CPU's interrupt and exception hardware and the syscall
/// gate. The machine's devices come next (`platform::init`).
pub fn init() {
    unimplemented!()
}
