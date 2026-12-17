//! The CPU the kernel runs on. One backend is built in, picked by the
//! target; the rest of the kernel names its modules as
//! `crate::arch::<module>` and never the backend's own path
//! (docs/architecture/portability.md). The board around the CPU is
//! `platform`.

#[cfg(target_arch = "x86_64")]
mod x86_64;
#[cfg(target_arch = "x86_64")]
pub use self::x86_64::*;

// Every other target: the `null` backend, which type-checks the neutral
// kernel and runs nothing (stage A9, `tools/arch/check_targets.py`).
#[cfg(not(target_arch = "x86_64"))]
mod null;
#[cfg(not(target_arch = "x86_64"))]
pub use null::*;
