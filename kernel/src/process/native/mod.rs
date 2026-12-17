//! The native personality's user ABI (stage A8): what a LazyOS program, as
//! opposed to a Linux one, sees of the CPU. Today that is the native signal
//! frame (`abi`); the syscall convention itself is `lazyos-sys`'s.

pub(crate) mod abi;
