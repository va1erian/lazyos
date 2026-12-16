//! The native `int 0x80` syscall gate: its register-save stub and the Rust
//! it lands in, which takes the entry lock and hands the frame to the
//! neutral dispatch table (`process::gate`).

use core::arch::global_asm;
use x86_64::structures::idt::HandlerFunc;

use super::TrapFrame;

// Frame layout, `cld` and switch-order contract: docs/architecture/tasks.md,
// "Entry stub contract".
// Syscall entry stub: save argument registers, dispatch, restore, iretq. An
// interrupt gate keeps the caller's direction flag, so it is cleared before
// any Rust runs (issue #405; `exec::switch` has the full story).
// `%gs` is swapped on a ring-3 `CS` at both ends (`arch::gsgate`).
global_asm!(concat!(
    r#"
    .global syscall_isr
    syscall_isr:
"#,
    crate::gs_entry_swap_on_user_cs!(),
    r#"
        push rdi
        push rsi
        push rdx
        push r8
        push r9
        push r10
        push rax
        cld                         /* see exec::switch: DF may be set */
        mov rdi, rsp
        call syscall_dispatch
        pop rax
        pop r10
        pop r9
        pop r8
        pop rdx
        pop rsi
        pop rdi
"#,
    crate::gs_exit_swap_on_user_cs!(),
    r#"
        iretq
    "#
));

extern "C" {
    fn syscall_isr();
}

/// The handler to install at vector `0x80` (DPL 3).
pub fn syscall_gate() -> HandlerFunc {
    // SAFETY: `syscall_isr` is a naked ISR with a compatible (no ABI) signature.
    unsafe { core::mem::transmute::<*const (), HandlerFunc>(syscall_isr as *const ()) }
}

/// The stub's call: an `int 0x80` from ring 3 takes the entry lock
/// (`sync::entry`) around the whole call, return work included.
#[no_mangle]
extern "C" fn syscall_dispatch(base: u64) {
    // SAFETY: the stub passes its `rsp`: the seven saved registers right
    // below the CPU's interrupt frame, on this task's kernel stack.
    let frame = unsafe { TrapFrame::native_syscall(base) };
    let user = frame.user_mode();
    crate::sync::entry::enter(user, frame.pc());
    crate::process::gate::dispatch(&frame);
    crate::sync::entry::leave(user);
}
