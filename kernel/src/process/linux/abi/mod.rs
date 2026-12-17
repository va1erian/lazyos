//! The user ABI of the Linux personality on this CPU (stage A5, seam S8 of
//! docs/arch-abstraction-plan.md): what differs between x86-64 Linux and
//! another CPU's Linux. The handlers (`process::linux::*`) are neutral and
//! named by the backend's syscall table; the backend also lays out the
//! structures whose bytes differ by CPU and the signal frame. One backend
//! is built in, picked by the target (docs/architecture/portability.md).

#[cfg(target_arch = "x86_64")]
mod x86_64;
#[cfg(target_arch = "x86_64")]
pub(crate) use self::x86_64::*;

// Every other target: the `null` CPU's (stage A9), which runs nothing.
#[cfg(not(target_arch = "x86_64"))]
mod null;
#[cfg(not(target_arch = "x86_64"))]
pub(crate) use self::null::*;
