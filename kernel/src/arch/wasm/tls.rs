//! The user thread pointer (S7) on WebAssembly: a word per CPU that the
//! syscall gate hands the program (its `__tls_base`), kept here.

use core::sync::atomic::{AtomicU64, Ordering};

/// The thread pointer of the user code that runs next on this CPU.
static TLS: AtomicU64 = AtomicU64::new(0);

/// The thread pointer installed now.
#[allow(dead_code)]
#[inline]
pub fn get() -> u64 {
    TLS.load(Ordering::Relaxed)
}

/// Install `value` as the thread pointer of the user code that runs next.
#[inline]
pub fn set(value: u64) {
    TLS.store(value, Ordering::Relaxed);
}
