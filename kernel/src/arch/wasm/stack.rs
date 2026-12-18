//! Kernel stack overflow on WebAssembly (stage WA2b). A task's kernel stack
//! is heap memory of the one linear memory, with nothing below it to fault
//! on: a Worker that ran past its bottom would write over whatever the heap
//! put there and go on. There is no guard page to take, so:
//!
//! - a canary word sits at the bottom of every task's stack, written when
//!   the stack is made ([`arm`]); a call that went deeper than the
//!   stack wrote over it, and the next check finds it changed;
//! - the stack pointer is checked against the stack, a [`GUARD`] of
//!   headroom kept.
//!
//! The checks run at the gate's way out, at every hand-over and every tick
//! (`threads::hand_over`, `gates`), and stop the kernel naming the stack:
//! late, but before the task runs on over what it overwrote.

use crate::task::KSTACK_SIZE;

/// The headroom below which a kernel stack counts as overflowed: more than
/// any one call into the kernel's leaf helpers takes.
pub const GUARD: u64 = 4096;

/// Bytes the canary takes at the bottom of a stack (`exec::STACK_RESERVED`).
pub const CANARY_BYTES: u64 = 8;

/// The canary of the stack whose bottom is `bottom`: a word no zeroed
/// stack holds, and one per stack, so a stale copy does not pass.
fn canary(bottom: u64) -> u64 {
    0x57ac_6ca7_a121_0bad ^ bottom
}

/// The bottom of the stack topping at `top`.
fn bottom_of(top: u64) -> u64 {
    top.saturating_sub(KSTACK_SIZE as u64)
}

/// Write the canary of the task stack topping at `top`, as the stack is
/// made (`task::kstack`, through `exec::arm_stack`).
pub(super) fn arm(top: u64) {
    if top == 0 {
        return;
    }
    let bottom = bottom_of(top);
    // SAFETY: `top` tops a kernel stack just made (`KernelStack::new`, or
    // the suite's own buffer of that size): `KSTACK_SIZE` bytes of the
    // kernel's memory, 16-aligned; its lowest word is the backend's
    // (`exec::STACK_RESERVED`), used by nothing else.
    unsafe { core::ptr::write_volatile(bottom as *mut u64, canary(bottom)) };
}

/// Whether the canary of the stack topping at `top` is intact.
fn intact(top: u64) -> bool {
    let bottom = bottom_of(top);
    // SAFETY: as in `arm`: the lowest word of a live task's kernel stack.
    unsafe { core::ptr::read_volatile(bottom as *const u64) == canary(bottom) }
}

/// Stop the kernel if the stack this Worker runs on, the task's kernel
/// stack topping at `top`, ran past its bottom or is within [`GUARD`]
/// bytes of it.
pub(super) fn check(top: u64) {
    if top == 0 {
        return;
    }
    check_canary(top);
    let sp = super::exec::stack_pointer();
    let bottom = bottom_of(top);
    if overflowed(sp, bottom, top) {
        panic!("kernel stack overflow: sp {sp:#x} outside {bottom:#x}+{GUARD:#x}..{top:#x}");
    }
}

/// Stop the kernel if the canary of the stack topping at `top` changed.
/// (Only the canary: away from the gate the Worker may run a task the
/// suite's harness switched to, on another stack.)
fn check_canary(top: u64) {
    if top != 0 && !intact(top) {
        let bottom = bottom_of(top);
        panic!(
            "kernel stack overflow: the canary at {bottom:#x} (stack to {top:#x}) was overwritten"
        );
    }
}

/// [`check_canary`] the stack of task `slot`.
pub(super) fn check_slot(slot: usize) {
    check_canary(crate::task::kstack_top(slot));
}

/// [`check_slot`] the task this Worker was started for, if any (the boot
/// Worker's stack is the host's).
pub(super) fn check_here() {
    if let Some(slot) = super::threads::home() {
        check_slot(slot);
    }
}

/// Whether `sp` is off the stack `[bottom, top)` or in its guard.
fn overflowed(sp: u64, bottom: u64, top: u64) -> bool {
    sp >= top || sp < bottom.saturating_add(GUARD)
}

/// [`overflowed`], for the suite (`tests/wasm_program.rs`).
#[cfg(lazyos_tests)]
pub fn overflowed_for_test(sp: u64, bottom: u64, top: u64) -> bool {
    overflowed(sp, bottom, top)
}

/// [`arm`], for the suite (on a stack-sized buffer of its own).
#[cfg(lazyos_tests)]
pub fn arm_for_test(top: u64) {
    arm(top);
}

/// [`intact`], for the suite.
#[cfg(lazyos_tests)]
pub fn intact_for_test(top: u64) -> bool {
    intact(top)
}
