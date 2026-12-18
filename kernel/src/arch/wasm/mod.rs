//! The WebAssembly CPU (stage WA1b of docs/arch-abstraction-plan.md): the
//! kernel compiled for `wasm32-unknown-unknown`, run by a host (Node, or a
//! page) on a Worker. The model is section 5.2 of the plan: one flat
//! linear memory (`layout`), address spaces as tables the kernel keeps and
//! reaches only through copies (`aspace`), no interrupts but the tick the
//! backend delivers itself (`irq`, `gates`), a host thread per task instead
//! of a stack switch (`threads`, stage WA2: one Worker runs at a time, the
//! one whose task the scheduler picked), and the host's clock and entropy.
//! The machine around it is `platform::web`. The suite runs in Node
//! (`tools/wasm/run.py`), and since WA2b runs programs, each a module on a
//! memory of its own on its task's Worker (`program`, `aspace::program`);
//! the page comes later.

pub mod aspace;
pub mod cpu;
pub mod exec;
pub mod fpu;
mod gates;
pub mod irq;
pub mod layout;
mod preempt;
mod probe;
#[cfg(lazyos_tests)]
pub use preempt::{steps as preempt_steps, takes as preempt_takes};
mod program;
pub mod psabi;
pub mod smp;
mod stack;
#[cfg(lazyos_tests)]
pub use stack::{
    arm_for_test as stack_arm_for_test, intact_for_test as stack_intact_for_test,
    overflowed_for_test as stack_overflowed_for_test, GUARD as STACK_GUARD,
};
mod threads;
pub mod time;
pub mod timer;
pub mod tls;
pub mod trap;
mod wasi;

/// The tick rate the backend delivers (`time`): 100 Hz, as x86-64's.
const TICK_HZ: u32 = 100;

/// Initialise the CPU: the counter's rate. There is no interrupt or
/// exception hardware to set up.
pub fn init() {
    // SAFETY: once, at boot, before any tick (`time::calibrate`'s contract).
    unsafe { time::calibrate(TICK_HZ) };
}
