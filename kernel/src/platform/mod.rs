//! The machine the kernel runs on, as opposed to the CPU it runs on
//! (`arch`): interrupt controllers, clocks, firmware tables and the console
//! of one kind of board. One machine is built in, picked by the target; the
//! rest of the kernel names its modules as `crate::platform::<module>`
//! (docs/architecture/portability.md).

#[cfg(target_arch = "x86_64")]
mod pc;
#[cfg(target_arch = "x86_64")]
pub use self::pc::*;

// The page that hosts a WebAssembly kernel (stage WA1b): Node or a browser.
#[cfg(target_arch = "wasm32")]
mod web;
#[cfg(target_arch = "wasm32")]
pub use self::web::*;

// Every other target: the `null` backend, which type-checks the neutral
// kernel and runs nothing (stage A9, `tools/arch/check_targets.py`).
#[cfg(not(any(target_arch = "x86_64", target_arch = "wasm32")))]
mod null;
#[cfg(not(any(target_arch = "x86_64", target_arch = "wasm32")))]
pub use null::*;
