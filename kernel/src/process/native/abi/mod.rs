//! The user ABI of the native personality on this CPU (stage A8, seam S8 of
//! docs/arch-abstraction-plan.md, the same shape as `process::linux::abi`):
//! the bytes of the native signal frame. Where the frame goes and whether
//! what is read back may be resumed is the neutral signal code's
//! (`task::signal::frames`, `task::signal::harden`). One backend is built
//! in, picked by the target (docs/architecture/portability.md).

#[cfg(target_arch = "x86_64")]
mod x86_64;
#[cfg(target_arch = "x86_64")]
pub(crate) use self::x86_64::*;

// Every other target: the `null` CPU's (stage A9), which runs nothing.
#[cfg(not(target_arch = "x86_64"))]
mod null;
#[cfg(not(target_arch = "x86_64"))]
pub(crate) use self::null::*;
