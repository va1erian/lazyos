//! The user thread pointer (S7): the `FS_BASE` register on x86-64.
//!
//! The value must be a user address (`task::valid_tls`, issue #222): a
//! non-canonical one faults the write in ring 0. Every caller checks it
//! first, at `arch_prctl`, at `clone` and at a switch (where the value is a
//! task's saved one, which passed the check when it was set).
//!
//! The contract: the kernel owns the thread pointer. A task's `Task.tls` is
//! the value, and a switch only installs it ([`set`]); nothing reads the
//! register back at switch-out. That holds here only because ring 3 cannot
//! write `FS_BASE`: `wrfsbase` needs `CR4.FSGSBASE`, which `arch::cpu::init`
//! keeps off, so the one way to change it is a syscall that updates
//! `Task.tls` too, and `Task.tls` is never stale. A backend whose user code
//! can write its thread pointer (aarch64's `TPIDR_EL0`, RISC-V's `tp`) must
//! save it back into `Task.tls` when a task leaves the CPU; that path does
//! not exist yet (`docs/architecture/portability.md`, "What is not neutral
//! yet").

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
