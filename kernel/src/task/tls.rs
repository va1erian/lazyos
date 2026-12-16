//! The user thread pointer: validation and installing it on the CPU.
//!
//! Split out of `task/mod.rs` (issue #194): the user-address rule is a
//! security boundary (issue #222), and keeping it beside the task table code
//! kept growing an already oversized file.

use super::{current, TASKS};

/// Whether `value` is a user address (below `mem::USER_END`), the only kind
/// that is safe as a thread pointer (issue #222): on x86-64 the `FS_BASE`
/// write with any larger value (the non-canonical hole or the higher half)
/// raises #GP in ring 0, so every value that reaches the CPU or a task's
/// saved `tls` must pass this.
pub fn valid_tls(value: u64) -> bool {
    crate::mem::layout::is_user(value)
}

/// Set the current task's user thread pointer, programming the CPU.
///
/// Returns `false` and changes nothing when `value` is not a valid thread
/// pointer (see [`valid_tls`]), so a non-canonical `arch_prctl(ARCH_SET_FS)`
/// reports `-EINVAL` instead of faulting in the kernel.
pub fn set_tls(value: u64) -> bool {
    if !valid_tls(value) {
        return false;
    }
    if let Some(task) = TASKS.lock()[current()].as_mut() {
        task.tls = value;
    }
    crate::arch::tls::set(value);
    true
}
