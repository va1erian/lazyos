//! The machine the kernel runs on, as opposed to the CPU it runs on
//! (`arch`): interrupt controllers, clocks, firmware tables and the console
//! of one kind of board. One machine is built in, picked by the target; the
//! rest of the kernel names its modules as `crate::platform::<module>`
//! (docs/architecture/portability.md).

#[cfg(target_arch = "x86_64")]
mod pc;
#[cfg(target_arch = "x86_64")]
pub use self::pc::*;

// Every other target: the `null` backend, which type-checks the neutral
// kernel and runs nothing (stage A9, `tools/arch/check_targets.py`).
#[cfg(not(target_arch = "x86_64"))]
mod null;
#[cfg(not(target_arch = "x86_64"))]
pub use null::*;
