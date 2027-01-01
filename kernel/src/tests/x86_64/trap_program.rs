//! The x86-64 half of the trap contract (`arch_contract::trap`): a ring-3
//! program that crosses every kind of gate holding a known value in every
//! register, and a signal handler that clobbers them all before
//! `rt_sigreturn`, so a frame accessor that drops or swaps one register
//! shows up as a wrong value after the round trip.
//!
//! The program runs at `CODE` (`gs_suite::spawn_user`'s 0x60_0000) and
//! reports at fixed words of its page: the result at `+0xF00` (42 when every
//! check held, `0x100 | stage` when the main loop's check at `stage` failed,
//! 0x200 when the handler saw wrong arguments), the handler's entry count at
//! `+0xF08`, the stage at `+0xF10` (its pid is kept at `+0xF18`). It loops until the handler ran the
//! number of times patched into it ([`Program::with_entries`]) and the test
//! set the word at `+0xF20` (once the timer sweep has entered it at least
//! once, so that path's round trip is checked too).
//!
//! Each round:
//! 1. loads twelve distinct values (`rbx rbp r12..r15 rdi rsi rdx r10 r8 r9`),
//!    makes a Linux `syscall` (`getpid`) and checks all twelve survived and
//!    the call returned a pid;
//! 2. makes a native `int 0x80` (`clock`) and checks the twelve again;
//! 3. sets `rcx` and `r11` too and spins with `rax` as the counter, so the
//!    tick preempts it (and the sweep may enter the handler from that frame),
//!    then checks all fourteen;
//! 4. sends itself `SIGUSR1` (`kill(getpid(), 10)`) with the ten registers
//!    that are not its arguments loaded, so the handler is entered on that
//!    syscall's return, and checks all twelve and the call's arguments.
//!
//! The kernel's signals arrive anywhere in that round: at a syscall return
//! (the `sysretq` path, with `rcx`/`r11` coming back through the full-return
//! `iretq`) or in the spin (the timer frame); stage 4's always at a syscall
//! return. Either way `rt_sigreturn` must put every register back.

use alloc::vec::Vec;
use core::arch::global_asm;

// The page words are absolute addresses (`CODE` + offset): the program is
// copied, so only its relative jumps and these absolutes may appear.
global_asm!(
    r#"
    .pushsection .text.lazyos_trap_program, "ax"
    .global lazyos_trap_program_start
lazyos_trap_program_start:
2:
    mov dword ptr [0x600F10], 1
    mov rbx, 0x11110001
    mov rbp, 0x11110002
    mov r12, 0x11110003
    mov r13, 0x11110004
    mov r14, 0x11110005
    mov r15, 0x11110006
    mov rdi, 0x11110007
    mov rsi, 0x11110008
    mov rdx, 0x11110009
    mov r10, 0x1111000a
    mov r8, 0x1111000b
    mov r9, 0x1111000c
    mov eax, 39
    syscall
    test rax, rax
    jle 8f
    call 7f
    mov dword ptr [0x600F10], 2
    mov eax, 8
    int 0x80
    call 7f
    mov dword ptr [0x600F10], 3
    mov rcx, 0x1111000d
    mov r11, 0x1111000e
    mov eax, 200000
3:
    pause
    sub rax, 1
    jnz 3b
    call 7f
    cmp rcx, 0x1111000d
    jne 8f
    cmp r11, 0x1111000e
    jne 8f
    mov dword ptr [0x600F10], 4
    mov eax, 39
    syscall
    mov qword ptr [0x600F18], rax
    mov rdi, rax
    mov esi, 10
    mov rbx, 0x11110001
    mov rbp, 0x11110002
    mov r12, 0x11110003
    mov r13, 0x11110004
    mov r14, 0x11110005
    mov r15, 0x11110006
    mov rdx, 0x11110009
    mov r10, 0x1111000a
    mov r8, 0x1111000b
    mov r9, 0x1111000c
    mov eax, 62
    syscall
    test rax, rax
    jnz 8f
    cmp rdi, qword ptr [0x600F18]
    jne 8f
    cmp rsi, 10
    jne 8f
    mov rdi, 0x11110007
    mov rsi, 0x11110008
    call 7f
    cmp dword ptr [0x600F08], 0x7ffffff0
    .global lazyos_trap_program_entries
lazyos_trap_program_entries:
    jb 2b
    cmp dword ptr [0x600F20], 0
    je 2b
    mov dword ptr [0x600F00], 42
4:
    pause
    jmp 4b

    /* The twelve values loaded at the top of a round; a mismatch fails
       the round (the stack holds only this call's return address). */
7:
    cmp rbx, 0x11110001
    jne 9f
    cmp rbp, 0x11110002
    jne 9f
    cmp r12, 0x11110003
    jne 9f
    cmp r13, 0x11110004
    jne 9f
    cmp r14, 0x11110005
    jne 9f
    cmp r15, 0x11110006
    jne 9f
    cmp rdi, 0x11110007
    jne 9f
    cmp rsi, 0x11110008
    jne 9f
    cmp rdx, 0x11110009
    jne 9f
    cmp r10, 0x1111000a
    jne 9f
    cmp r8, 0x1111000b
    jne 9f
    cmp r9, 0x1111000c
    jne 9f
    ret
9:
    add rsp, 8
8:
    mov eax, dword ptr [0x600F10]
    or eax, 0x100
    mov dword ptr [0x600F00], eax
5:
    pause
    jmp 5b

    /* SIGUSR1 with SA_SIGINFO: (sig, siginfo *, ucontext *). */
    .global lazyos_trap_program_handler
lazyos_trap_program_handler:
    cmp rdi, 10
    jne 6f
    test rsi, rsi
    jz 6f
    test rdx, rdx
    jz 6f
    cmp dword ptr [rsi], 10
    jne 6f
    lock inc dword ptr [0x600F08]
    mov rax, -1
    mov rbx, -1
    mov rcx, -1
    mov rdx, -1
    mov rsi, -1
    mov rdi, -1
    mov rbp, -1
    mov r8, -1
    mov r9, -1
    mov r10, -1
    mov r11, -1
    mov r12, -1
    mov r13, -1
    mov r14, -1
    mov r15, -1
    ret
6:
    mov dword ptr [0x600F00], 0x200
1:
    pause
    jmp 1b

    .global lazyos_trap_program_restorer
lazyos_trap_program_restorer:
    mov eax, 15
    syscall
    ud2
    .global lazyos_trap_program_end
lazyos_trap_program_end:
    .popsection
"#
);

extern "C" {
    static lazyos_trap_program_start: u8;
    static lazyos_trap_program_entries: u8;
    static lazyos_trap_program_handler: u8;
    static lazyos_trap_program_restorer: u8;
    static lazyos_trap_program_end: u8;
}

/// The program's bytes and where its handler and restorer sit in them.
pub(in crate::tests) struct Program {
    pub(in crate::tests) code: Vec<u8>,
    pub(in crate::tests) handler: u64,
    pub(in crate::tests) restorer: u64,
}

impl Program {
    /// The program, finishing once its handler ran `entries` times.
    pub(in crate::tests) fn with_entries(entries: u32) -> Program {
        let start = addr(&raw const lazyos_trap_program_start);
        // SAFETY: the two labels bound the program assembled above.
        let mut code = unsafe {
            text(
                &raw const lazyos_trap_program_start,
                &raw const lazyos_trap_program_end,
            )
        };
        // The `cmp [count], imm32` ends right at the `entries` label.
        let at = (addr(&raw const lazyos_trap_program_entries) - start) as usize;
        code[at - 4..at].copy_from_slice(&entries.to_le_bytes());
        Program {
            code,
            handler: addr(&raw const lazyos_trap_program_handler) - start,
            restorer: addr(&raw const lazyos_trap_program_restorer) - start,
        }
    }
}

/// A copy of the program assembled between two labels.
///
/// # Safety
/// `start..end` must be one program in the kernel's text, which is readable
/// and never written.
pub(super) unsafe fn text(start: *const u8, end: *const u8) -> Vec<u8> {
    let len = (addr(end) - addr(start)) as usize;
    // SAFETY: the caller's contract.
    unsafe { core::slice::from_raw_parts(start, len) }.to_vec()
}

fn addr(symbol: *const u8) -> u64 {
    symbol as u64
}
