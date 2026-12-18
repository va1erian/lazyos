//! Kernel stack overflow on WebAssembly (stage WA2b). A task's kernel stack
//! is heap memory of the one linear memory, with nothing below it to fault
//! on: a Worker that ran past its bottom would write over whatever the heap
//! put there and go on. There is no guard page to take, so the gate checks
//! the stack pointer on the way in and out of every syscall, and a stack
//! within [`GUARD`] bytes of its bottom stops the kernel there, naming it,
//! before the next call can go further.

use crate::task::KSTACK_SIZE;

/// The headroom below which a kernel stack counts as overflowed: more than
/// any one call into the kernel's leaf helpers takes.
pub const GUARD: u64 = 4096;

/// Stop the kernel if the stack this Worker runs on, the task's kernel
/// stack topping at `top`, is within [`GUARD`] bytes of its bottom.
pub(super) fn check(top: u64) {
    let sp = super::exec::stack_pointer();
    let bottom = top.saturating_sub(KSTACK_SIZE as u64);
    if !overflowed(sp, bottom, top) {
        return;
    }
    panic!("kernel stack overflow: sp {sp:#x} outside {bottom:#x}+{GUARD:#x}..{top:#x}");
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
