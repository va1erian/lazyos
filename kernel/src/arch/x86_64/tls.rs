//! The user thread pointer (S7): the `FS_BASE` register on x86-64.
//!
//! The value must be a user address (`task::valid_tls`, issue #222): a
//! non-canonical one faults the write in ring 0. Every caller checks it
//! first, at `arch_prctl`, at `clone` and at a switch (where the value is a
//! task's saved one, which passed the check when it was set).

use super::msr;

/// The thread pointer the CPU holds now.
// Read by the contract suite; `arch_prctl(ARCH_GET_FS)` moves onto it with
// the user ABI (A5).
#[allow(dead_code)]
#[inline]
pub fn get() -> u64 {
    msr::read(msr::IA32_FS_BASE)
}

/// Install `value` as the thread pointer of the code that runs next in
/// ring 3. `value` must be a user address (see the module docs).
#[inline]
pub fn set(value: u64) {
    debug_assert!(crate::mem::layout::is_user(value));
    msr::write(msr::IA32_FS_BASE, value);
}
