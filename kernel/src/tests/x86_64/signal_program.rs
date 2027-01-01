//! The ring-3 program of `signal_suite::user_return`: it waits in user mode
//! for the kernel to say that a signal was sent, and then makes the one kind
//! of system call that loses a signal the kernel has not delivered yet.
//!
//! It runs at `CODE` (`arch_contract::round_trip`'s 0x60_0000) and talks to
//! the test through words of its page: the round the kernel started at
//! `+0xF20`, the rounds the program finished at `+0xF10`, the handler's entry
//! count at `+0xF08`, and the result at `+0xF00` (0 while all is well,
//! `0x100 | round` when a round's signal was missing).
//!
//! In round `n` the handler must have run `n` times before the call acts:
//!
//! * odd rounds block `SIGUSR1` (`rt_sigprocmask`), as a thread that exits
//!   does. A signal still pending then is held back for good, so the count
//!   is one short after the call;
//! * even rounds sleep on the count itself (`futex(FUTEX_WAIT, n - 1)`), as a
//!   semaphore the handler posts does. A signal still pending then leaves the
//!   word unchanged, and the thread sleeps with nobody left to wake it.

use super::trap_program::Program;
use core::arch::global_asm;

global_asm!(
    r#"
    .pushsection .text.lazyos_signal_program, "ax"
    .global lazyos_signal_program_start
lazyos_signal_program_start:
    xor ebx, ebx
2:
    inc ebx
3:
    pause
    cmp dword ptr [0x600F20], ebx
    jb 3b
    test ebx, 1
    jz 4f
    /* rt_sigprocmask(SIG_BLOCK, {{SIGUSR1}}, NULL, 8) */
    mov qword ptr [0x600F30], 0x200
    xor edi, edi
    mov esi, 0x600F30
    xor edx, edx
    mov r10d, 8
    mov eax, 14
    syscall
    test rax, rax
    jnz 8f
    cmp dword ptr [0x600F08], ebx
    jne 8f
    /* rt_sigprocmask(SIG_UNBLOCK, ...) */
    mov edi, 1
    mov esi, 0x600F30
    xor edx, edx
    mov r10d, 8
    mov eax, 14
    syscall
    test rax, rax
    jnz 8f
    jmp 5f
4:
    /* futex(&count, FUTEX_WAIT, n - 1, NULL) while the count is n - 1 */
    mov edi, 0x600F08
    xor esi, esi
    lea edx, [rbx - 1]
    xor r10d, r10d
    mov eax, 202
    syscall
    cmp dword ptr [0x600F08], ebx
    jne 8f
5:
    mov dword ptr [0x600F10], ebx
    jmp 2b
8:
    or ebx, 0x100
    mov dword ptr [0x600F00], ebx
9:
    pause
    jmp 9b

    .global lazyos_signal_program_handler
lazyos_signal_program_handler:
    lock inc dword ptr [0x600F08]
    ret

    .global lazyos_signal_program_restorer
lazyos_signal_program_restorer:
    mov eax, 15
    syscall
    ud2
    .global lazyos_signal_program_end
lazyos_signal_program_end:
    .popsection

    .pushsection .text.lazyos_native_sleeper, "ax"
    .global lazyos_native_sleeper_start
lazyos_native_sleeper_start:
2:
    pause
    cmp dword ptr [0x600F20], 0
    je 2b
    /* timesys(SLEEP_UNTIL, never): only a signal ends it */
    mov edi, 1
    mov rsi, 0x7fffffffffffffff
    mov eax, 34
    int 0x80
    mov dword ptr [0x600F00], 1
3:
    pause
    jmp 3b
    .global lazyos_native_sleeper_end
lazyos_native_sleeper_end:
    .popsection
"#
);

extern "C" {
    static lazyos_signal_program_start: u8;
    static lazyos_signal_program_handler: u8;
    static lazyos_signal_program_restorer: u8;
    static lazyos_signal_program_end: u8;
    static lazyos_native_sleeper_start: u8;
    static lazyos_native_sleeper_end: u8;
}

/// The program of the module docs.
pub(in crate::tests) fn waiter() -> Program {
    let start = (&raw const lazyos_signal_program_start) as u64;
    Program {
        // SAFETY: the two labels bound the program assembled above.
        code: unsafe {
            super::trap_program::text(
                &raw const lazyos_signal_program_start,
                &raw const lazyos_signal_program_end,
            )
        },
        handler: (&raw const lazyos_signal_program_handler) as u64 - start,
        restorer: (&raw const lazyos_signal_program_restorer) as u64 - start,
    }
}

/// A program that waits for the word at `+0xF20` in user mode, then sleeps
/// without end in a native call. It has no handler of its own.
pub(in crate::tests) fn native_sleeper() -> Program {
    Program {
        // SAFETY: the two labels bound the program assembled above.
        code: unsafe {
            super::trap_program::text(
                &raw const lazyos_native_sleeper_start,
                &raw const lazyos_native_sleeper_end,
            )
        },
        handler: 0,
        restorer: 0,
    }
}
