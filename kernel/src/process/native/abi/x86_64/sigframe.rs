//! The x86-64 native signal frame: `[old_rip, old_rsp, old_rflags, sig,
//! r15 r14 r13 r12 r11 r10 r9 r8 rbp rdi rsi rdx rcx rbx rax]`, one word
//! each, in a 20-word reservation. The handler is entered with `rsp` at
//! `old_rip`, so a bare `ret` returns to the interrupted instruction (the
//! registers are not restored: native programs have no `sigreturn` yet).
//! This file only turns a register set into those words and back; where the
//! frame goes is `task::signal::frames`'.

use crate::arch::trap::{UserContext, UserRegisters};
use crate::user_ptr;

/// Words reserved for the frame: the return context, then the registers.
const WORDS: u64 = 20;
/// Bytes reserved for the frame below the red zone.
pub(crate) const FRAME_SIZE: u64 = WORDS * 8;
/// Where the general registers start, after `old_rip`, `old_rsp`,
/// `old_rflags` and the signal number.
const GP: u64 = 32;

fn write_u64(addr: u64, value: u64) {
    // SAFETY: the caller works within a mapped user stack (the neutral code
    // placed the frame below a stack it checked).
    unsafe { user_ptr::write::<u64>(addr, value) };
}

fn read_u64(addr: u64) -> u64 {
    // SAFETY: the caller works within a mapped user stack.
    unsafe { user_ptr::read::<u64>(addr) }
}

/// The general registers in frame order.
fn general(r: &UserRegisters) -> [u64; 15] {
    [
        r.r15, r.r14, r.r13, r.r12, r.r11, r.r10, r.r9, r.r8, r.rbp, r.rdi, r.rsi, r.rdx, r.rcx,
        r.rbx, r.rax,
    ]
}

/// Write `regs` and `sig` as the frame at `frame`.
pub(crate) fn encode(frame: u64, regs: &UserContext, sig: u8) {
    let r = regs.abi_registers();
    write_u64(frame, r.rip);
    write_u64(frame + 8, r.rsp);
    write_u64(frame + 16, r.rflags);
    write_u64(frame + 24, u64::from(sig));
    for (index, value) in general(&r).iter().enumerate() {
        write_u64(frame + GP + index as u64 * 8, *value);
    }
}

/// The registers and signal number of the frame at `frame`. The values are
/// not trusted: whoever resumes them sanitises them first.
pub(crate) fn decode(frame: u64) -> (UserContext, u8) {
    let word = |index: u64| read_u64(frame + GP + index * 8);
    let r = UserRegisters {
        rip: read_u64(frame),
        rsp: read_u64(frame + 8),
        rflags: read_u64(frame + 16),
        r15: word(0),
        r14: word(1),
        r13: word(2),
        r12: word(3),
        r11: word(4),
        r10: word(5),
        r9: word(6),
        r8: word(7),
        rbp: word(8),
        rdi: word(9),
        rsi: word(10),
        rdx: word(11),
        rcx: word(12),
        rbx: word(13),
        rax: word(14),
    };
    (
        UserContext::from_abi_registers(&r),
        read_u64(frame + 24) as u8,
    )
}
