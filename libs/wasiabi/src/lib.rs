//! WASI preview 1 as the WebAssembly kernel's WASI personality serves it
//! (stage WA4a of docs/arch-abstraction-plan.md, section 5.3, decision 3).
//!
//! `std` programs for `wasm32-wasip1-threads` import their system interface
//! from the module `wasi_snapshot_preview1` (and `wasi.thread-spawn`), by
//! name. This crate is the one table of what the kernel serves: each
//! import's name and exact signature ([`FUNCS`]), which the loader holds a
//! module's imports to (`libs/wasmprog`) and the kernel exports one function
//! for (`wasi_<name>`, `kernel/src/arch/wasm/wasi.rs`); the errno numbers
//! ([`errno`]); and the byte layout of every structure a call reads or
//! writes in the program's memory ([`layout`]). The values are those of the
//! `wasi` crate 0.11.1 (`wasi-snapshot-preview1`), the bindings `std` itself
//! uses; the host tests hold the layouts to them.
//!
//! `no_std`, no allocation: the kernel links it on wasm32, the host tests
//! run it everywhere (`cargo test -p wasiabi`).

#![no_std]

#[cfg(test)]
extern crate std;

pub mod errno;
mod funcs;
pub mod layout;
#[cfg(test)]
mod tests;

pub use funcs::{find, nr, Func, FUNCS, MODULE, THREADS_MODULE};

/// A value type of a WASI import: preview 1 uses only these two.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Val {
    I32,
    I64,
}

impl Val {
    /// The value type's byte in a WebAssembly type section.
    pub const fn code(self) -> u8 {
        match self {
            Val::I32 => 0x7f,
            Val::I64 => 0x7e,
        }
    }
}

/// The type of a file (`filetype`).
pub mod filetype {
    pub const UNKNOWN: u8 = 0;
    pub const CHARACTER_DEVICE: u8 = 2;
    pub const DIRECTORY: u8 = 3;
    pub const REGULAR_FILE: u8 = 4;
    pub const SOCKET_STREAM: u8 = 6;
    pub const SYMBOLIC_LINK: u8 = 7;
}

/// `oflags`: how `path_open` opens.
pub mod oflags {
    pub const CREAT: u16 = 1 << 0;
    pub const DIRECTORY: u16 = 1 << 1;
    pub const EXCL: u16 = 1 << 2;
    pub const TRUNC: u16 = 1 << 3;
    /// Every flag preview 1 defines.
    pub const ALL: u16 = CREAT | DIRECTORY | EXCL | TRUNC;
}

/// `fdflags`: a descriptor's flags.
pub mod fdflags {
    pub const APPEND: u16 = 1 << 0;
    pub const DSYNC: u16 = 1 << 1;
    pub const NONBLOCK: u16 = 1 << 2;
    pub const RSYNC: u16 = 1 << 3;
    pub const SYNC: u16 = 1 << 4;
    /// Every flag preview 1 defines.
    pub const ALL: u16 = APPEND | DSYNC | NONBLOCK | RSYNC | SYNC;
}

/// `lookupflags`: whether the last component's symlink is followed.
pub mod lookupflags {
    pub const SYMLINK_FOLLOW: u32 = 1 << 0;
}

/// `whence`: where `fd_seek` counts from.
pub mod whence {
    pub const SET: u8 = 0;
    pub const CUR: u8 = 1;
    pub const END: u8 = 2;
}

/// `clockid`.
pub mod clock {
    pub const REALTIME: u32 = 0;
    pub const MONOTONIC: u32 = 1;
    pub const PROCESS_CPUTIME: u32 = 2;
    pub const THREAD_CPUTIME: u32 = 3;
}

/// `eventtype`: what a subscription waits for.
pub mod eventtype {
    pub const CLOCK: u8 = 0;
    pub const FD_READ: u8 = 1;
    pub const FD_WRITE: u8 = 2;
}

/// `subclockflags`.
pub mod subclockflags {
    /// The timeout is an absolute time, not a delay.
    pub const ABSTIME: u16 = 1 << 0;
}

/// `preopentype`: the one kind of preopened resource, a directory.
pub const PREOPENTYPE_DIR: u8 = 0;

/// The rights a descriptor reports: all 30 of preview 1. Rights are
/// advisory here (as in current runtimes); what a program may do is decided
/// by the kernel's own checks on each call.
pub const RIGHTS_ALL: u64 = (1 << 30) - 1;

/// The rights a program's libc looks at.
pub mod rights {
    /// `fd_read`: the descriptor may be read (`path_open` asks for it).
    pub const FD_READ: u64 = 1 << 1;
    /// `fd_seek`: absent on a stream (`isatty` looks for its absence).
    pub const FD_SEEK: u64 = 1 << 2;
    /// `fd_tell`: absent on a stream.
    pub const FD_TELL: u64 = 1 << 5;
    /// `fd_write`: the descriptor may be written.
    pub const FD_WRITE: u64 = 1 << 6;
}
