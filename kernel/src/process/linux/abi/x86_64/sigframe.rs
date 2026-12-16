//! The x86-64 Linux signal frame (`struct rt_sigframe`): the restorer
//! pointer, `struct ucontext` with its `struct sigcontext`, then the
//! `siginfo_t` (`arch/x86/include/asm/sigframe.h`). This file only turns a
//! register set into those bytes and back. Where the frame goes, whether
//! its addresses are user memory and whether the registers read back may be
//! resumed is decided by the neutral signal code (`task::signal::frames`,
//! `task::signal::harden`), so no backend can skip those checks.

use crate::arch::fpu::FpState;
use crate::arch::trap::UserContext;
use crate::task::signal::harden::read_word;
use crate::user_ptr;

/// Bytes reserved for the frame on the user stack: `pretcode` (8) +
/// `ucontext_t` (304) + `siginfo_t` (128), rounded up with slack.
pub(crate) const FRAME_SIZE: u64 = 512;
/// The x86-64 System V red zone, which the interrupted code may be using
/// below its `rsp`. The native personality's frame leaves it too.
pub(crate) const RED_ZONE: u64 = 128;
/// How far past the frame's base `rsp` is when the restorer issues
/// `rt_sigreturn`: its `ret` popped `pretcode`.
pub(crate) const SIGRETURN_SP_OFFSET: u64 = 8;
/// `MINSIGSTKSZ`: the smallest alternate stack `sigaltstack` accepts.
pub(crate) const MINSIGSTKSZ: u64 = 2048;

/// Offsets inside the frame. `mcontext` is the kernel `struct sigcontext`
/// musl also uses (`mcontext_t`).
pub(crate) mod lf {
    // ucontext_t starts after `pretcode`.
    pub const UC_FLAGS: u64 = 8;
    pub const UC_LINK: u64 = 16;
    pub const UC_STACK: u64 = 24;
    pub const MCONTEXT: u64 = 48;
    pub const UC_SIGMASK: u64 = 304;
    pub const SIGINFO: u64 = 312;
    // sigcontext fields, relative to MCONTEXT.
    pub const R8: u64 = 0;
    pub const R9: u64 = 8;
    pub const R10: u64 = 16;
    pub const R11: u64 = 24;
    pub const R12: u64 = 32;
    pub const R13: u64 = 40;
    pub const R14: u64 = 48;
    pub const R15: u64 = 56;
    pub const RDI: u64 = 64;
    pub const RSI: u64 = 72;
    pub const RBP: u64 = 80;
    pub const RBX: u64 = 88;
    pub const RDX: u64 = 96;
    pub const RAX: u64 = 104;
    pub const RCX: u64 = 112;
    pub const RSP: u64 = 120;
    pub const RIP: u64 = 128;
    pub const EFLAGS: u64 = 136;
    pub const CS: u64 = 144;
    pub const GS: u64 = 146;
    pub const FS: u64 = 148;
    pub const SS: u64 = 150;
    pub const ERR: u64 = 152;
    pub const TRAPNO: u64 = 160;
    pub const OLDMASK: u64 = 168;
    pub const CR2: u64 = 176;
    pub const FPSTATE: u64 = 184;
}

/// Where the encoder put the parts a handler is passed.
pub(crate) struct Encoded {
    /// The `siginfo_t` the neutral code fills in.
    pub(crate) info: u64,
    /// The `ucontext_t`.
    pub(crate) ucontext: u64,
}

pub(super) fn write_u64(addr: u64, value: u64) {
    // Safety: the caller works within a mapped user stack.
    unsafe { user_ptr::write::<u64>(addr, value) };
}

pub(super) fn write_u32(addr: u64, value: u32) {
    // Safety: the caller works within a mapped user stack.
    unsafe { user_ptr::write::<u32>(addr, value) };
}

fn write_u16(addr: u64, value: u16) {
    // Safety: the caller works within a mapped user stack.
    unsafe { user_ptr::write::<u16>(addr, value) };
}

/// Write the frame at `frame` (from `frame_base`) and the FP image at
/// `fp_addr` (from `fp_state_below`): the restorer, the `ucontext_t` with
/// `regs`, and the two masks, already in Linux `sigset_t` order (`oldmask`
/// the handler's, `sigmask` the one `rt_sigreturn` restores).
pub(crate) fn encode(
    frame: u64,
    fp_addr: u64,
    regs: &UserContext,
    restorer: u64,
    (oldmask, sigmask): (u64, u64),
    fp: &FpState,
) -> Encoded {
    write_u64(frame, restorer);
    // ucontext_t.
    // `UC_FP_XSTATE`: the frame carries an XSAVE area (`fpframe`).
    write_u64(
        frame + lf::UC_FLAGS,
        u64::from(crate::arch::cpu::xsave_mask() != 0),
    );
    write_u64(frame + lf::UC_LINK, 0);
    // uc_stack: report the (empty by default) alternate stack slot musl reads.
    write_u64(frame + lf::UC_STACK, 0);
    write_u32(frame + lf::UC_STACK + 8, 0);
    write_u64(frame + lf::UC_STACK + 16, 0);
    let mc = frame + lf::MCONTEXT;
    write_u64(mc + lf::R8, regs.r8);
    write_u64(mc + lf::R9, regs.r9);
    write_u64(mc + lf::R10, regs.r10);
    write_u64(mc + lf::R11, regs.r11);
    write_u64(mc + lf::R12, regs.r12);
    write_u64(mc + lf::R13, regs.r13);
    write_u64(mc + lf::R14, regs.r14);
    write_u64(mc + lf::R15, regs.r15);
    write_u64(mc + lf::RDI, regs.rdi);
    write_u64(mc + lf::RSI, regs.rsi);
    write_u64(mc + lf::RBP, regs.rbp);
    write_u64(mc + lf::RBX, regs.rbx);
    write_u64(mc + lf::RDX, regs.rdx);
    write_u64(mc + lf::RAX, regs.rax);
    write_u64(mc + lf::RCX, regs.rcx);
    write_u64(mc + lf::RSP, regs.rsp);
    write_u64(mc + lf::RIP, regs.rip);
    write_u64(mc + lf::EFLAGS, regs.rflags);
    let selectors = crate::arch::gdt::selectors();
    write_u16(mc + lf::CS, selectors.user_code);
    write_u16(mc + lf::GS, 0);
    write_u16(mc + lf::FS, 0);
    write_u16(mc + lf::SS, selectors.user_data);
    write_u64(mc + lf::ERR, 0);
    write_u64(mc + lf::TRAPNO, 0);
    write_u64(mc + lf::OLDMASK, oldmask);
    write_u64(mc + lf::CR2, 0);
    // The interrupted x87/SSE/AVX state, for the handler to read or edit and
    // `rt_sigreturn` to restore.
    super::fpframe::write(fp_addr, fp);
    write_u64(mc + lf::FPSTATE, fp_addr);
    write_u64(frame + lf::UC_SIGMASK, sigmask);
    Encoded {
        info: frame + lf::SIGINFO,
        ucontext: frame + lf::UC_FLAGS,
    }
}

/// The registers and the Linux `sigset_t` of the frame at `frame`, or `None`
/// when a word of it cannot be read. The caller checked that the frame is
/// user memory; the values are not trusted (`harden::sanitize_regs`).
pub(crate) fn decode(frame: u64) -> Option<(UserContext, u64)> {
    let mc = frame + lf::MCONTEXT;
    let regs = UserContext {
        r8: read_word(mc + lf::R8)?,
        r9: read_word(mc + lf::R9)?,
        r10: read_word(mc + lf::R10)?,
        r11: read_word(mc + lf::R11)?,
        r12: read_word(mc + lf::R12)?,
        r13: read_word(mc + lf::R13)?,
        r14: read_word(mc + lf::R14)?,
        r15: read_word(mc + lf::R15)?,
        rdi: read_word(mc + lf::RDI)?,
        rsi: read_word(mc + lf::RSI)?,
        rbp: read_word(mc + lf::RBP)?,
        rbx: read_word(mc + lf::RBX)?,
        rdx: read_word(mc + lf::RDX)?,
        rax: read_word(mc + lf::RAX)?,
        rcx: read_word(mc + lf::RCX)?,
        rsp: read_word(mc + lf::RSP)?,
        rip: read_word(mc + lf::RIP)?,
        rflags: read_word(mc + lf::EFLAGS)?,
    };
    Some((regs, read_word(frame + lf::UC_SIGMASK)?))
}

/// The `fpstate` pointer of the frame at `frame`, or `None` if unreadable.
pub(crate) fn fpstate_pointer(frame: u64) -> Option<u64> {
    read_word(frame + lf::MCONTEXT + lf::FPSTATE)
}
