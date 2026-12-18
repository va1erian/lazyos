//! The user thread pointer (S7), with no CPU behind it.

/// The thread pointer the CPU holds now.
#[allow(dead_code)]
#[inline]
pub fn get() -> u64 {
    unimplemented!()
}

/// Install `value` as the thread pointer of the user code that runs next.
#[inline]
pub fn set(_value: u64) {
    unimplemented!()
}
