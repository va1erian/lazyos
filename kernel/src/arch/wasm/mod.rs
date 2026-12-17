//! The WebAssembly CPU (stage WA1b of docs/arch-abstraction-plan.md): the
//! kernel compiled for `wasm32-unknown-unknown`, run by a host (Node, or a
//! page) on a Worker. The model is section 5.2 of the plan: one flat
//! linear memory (`layout`), address spaces as tables the kernel keeps and
//! reaches only through copies (`aspace`), no interrupts but the tick the
//! backend delivers itself (`irq`, `gates`), a host thread per task instead
//! of a context switch (`exec::HOST_THREADS`), and the host's clock and
//! entropy. The machine around it is `platform::web`.
//!
//! WA1b runs the kernel's own suite on one Worker (`tools/wasm/run.py`);
//! programs, more Workers and the page are WA2 and later.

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

/// The tick rate the backend delivers (`time`): 100 Hz, as x86-64's.
const TICK_HZ: u32 = 100;

/// Initialise the CPU: the counter's rate. There is no interrupt or
/// exception hardware to set up.
pub fn init() {
    // SAFETY: once, at boot, before any tick (`time::calibrate`'s contract).
    unsafe { time::calibrate(TICK_HZ) };
}
