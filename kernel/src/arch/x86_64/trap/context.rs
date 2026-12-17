//! [`UserContext`]: every register a user thread owns at a boundary back to
//! ring 3 (a syscall return, a tick, a fault), held by value in kernel memory.
//!
//! Neutral code reaches it through the accessors (`pc`, `sp`, `arg`,
//! `set_ret`, `enter_handler`). The fields are private to `arch`; the user
//! ABI backends (`process/<personality>/abi/x86_64/`, which lay the
//! registers out in signal frames) and the x86-64 suites go through
//! [`UserRegisters`] ([`UserContext::abi_registers`],
//! [`UserContext::from_abi_registers`]), which `tools/arch/check_leaks.py`
//! keeps out of every other file (stage A8).

/// RFLAGS.IF.
const FLAGS_IF: u64 = 1 << 9;
/// Bit 1 of RFLAGS always reads as one.
const FLAGS_FIXED: u64 = 1 << 1;
/// The flags user code may change (Linux's `FIX_EFLAGS`): CF PF AF ZF SF TF DF
/// OF AC RF. IOPL, IF, VM, VIF/VIP, ID and NT are never taken from user memory.
const USER_FLAGS_MASK: u64 = 0x0001 // CF
    | 0x0004 // PF
    | 0x0010 // AF
    | 0x0040 // ZF
    | 0x0080 // SF
    | 0x0100 // TF
    | 0x0400 // DF
    | 0x0800 // OF
    | 0x1_0000 // RF
    | 0x4_0000; // AC

/// Flags as a return to ring 3 may safely load them: only user-modifiable
/// bits from `flags`, interrupts always enabled (a task can never run with
/// `IF` clear and starve its CPU), IOPL zero. The one sink every context
/// built from user memory passes through before it is resumed.
pub const fn sanitize_flags(flags: u64) -> u64 {
    (flags & USER_FLAGS_MASK) | FLAGS_IF | FLAGS_FIXED
}

/// The user registers at a delivery boundary. The field order matches the
/// general registers of a saved [`TrapFrame`](super::TrapFrame) (`r15` at
/// word 0), so a frame copies in and out without shuffling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserContext {
    pub(in crate::arch) r15: u64,
    pub(in crate::arch) r14: u64,
    pub(in crate::arch) r13: u64,
    pub(in crate::arch) r12: u64,
    pub(in crate::arch) r11: u64,
    pub(in crate::arch) r10: u64,
    pub(in crate::arch) r9: u64,
    pub(in crate::arch) r8: u64,
    pub(in crate::arch) rbp: u64,
    pub(in crate::arch) rdi: u64,
    pub(in crate::arch) rsi: u64,
    pub(in crate::arch) rdx: u64,
    pub(in crate::arch) rcx: u64,
    pub(in crate::arch) rbx: u64,
    pub(in crate::arch) rax: u64,
    pub(in crate::arch) rip: u64,
    pub(in crate::arch) rsp: u64,
    pub(in crate::arch) rflags: u64,
}

/// [`UserContext`]'s registers by name, for the user ABI backends that lay
/// them out in memory (`process/<personality>/abi/x86_64/`: the Linux
/// `sigcontext`, the native signal frame) and the x86-64 suites. Nothing
/// else names it (`tools/arch/check_leaks.py`, the `abiregs` rule): neutral
/// code uses `UserContext`'s accessors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserRegisters {
    pub r15: u64,
    pub r14: u64,
    pub r13: u64,
    pub r12: u64,
    pub r11: u64,
    pub r10: u64,
    pub r9: u64,
    pub r8: u64,
    pub rbp: u64,
    pub rdi: u64,
    pub rsi: u64,
    pub rdx: u64,
    pub rcx: u64,
    pub rbx: u64,
    pub rax: u64,
    pub rip: u64,
    pub rsp: u64,
    pub rflags: u64,
}

impl UserContext {
    /// A context whose every register holds a different value derived from
    /// `seed` (test kernels): a round trip through a frame must put each
    /// register back in its own place, which equal values would not show.
    #[cfg(lazyos_tests)]
    pub fn pattern(seed: u64) -> Self {
        let mut words = [0u64; 18];
        for (index, word) in (1u64..).zip(words.iter_mut()) {
            *word = seed.wrapping_add(index.wrapping_mul(0x0101_0101_0101_0101));
        }
        let [r15, r14, r13, r12, r11, r10, r9, r8, rbp, rdi, rsi, rdx, rcx, rbx, rax, rip, rsp, rflags] =
            words;
        Self {
            r15,
            r14,
            r13,
            r12,
            r11,
            r10,
            r9,
            r8,
            rbp,
            rdi,
            rsi,
            rdx,
            rcx,
            rbx,
            rax,
            rip,
            rsp,
            rflags,
        }
    }

    /// The registers by name, for a user ABI backend ([`UserRegisters`]).
    pub fn abi_registers(&self) -> UserRegisters {
        UserRegisters {
            r15: self.r15,
            r14: self.r14,
            r13: self.r13,
            r12: self.r12,
            r11: self.r11,
            r10: self.r10,
            r9: self.r9,
            r8: self.r8,
            rbp: self.rbp,
            rdi: self.rdi,
            rsi: self.rsi,
            rdx: self.rdx,
            rcx: self.rcx,
            rbx: self.rbx,
            rax: self.rax,
            rip: self.rip,
            rsp: self.rsp,
            rflags: self.rflags,
        }
    }

    /// A context from registers a user ABI backend read ([`UserRegisters`]).
    /// The flags are taken as given: whoever resumes it sanitises them
    /// (`signal::harden::sanitize_regs`).
    pub fn from_abi_registers(regs: &UserRegisters) -> Self {
        Self {
            r15: regs.r15,
            r14: regs.r14,
            r13: regs.r13,
            r12: regs.r12,
            r11: regs.r11,
            r10: regs.r10,
            r9: regs.r9,
            r8: regs.r8,
            rbp: regs.rbp,
            rdi: regs.rdi,
            rsi: regs.rsi,
            rdx: regs.rdx,
            rcx: regs.rcx,
            rbx: regs.rbx,
            rax: regs.rax,
            rip: regs.rip,
            rsp: regs.rsp,
            rflags: regs.rflags,
        }
    }

    /// The instruction the thread resumes at.
    #[inline]
    pub fn pc(&self) -> u64 {
        self.rip
    }

    /// The user stack pointer.
    #[inline]
    pub fn sp(&self) -> u64 {
        self.rsp
    }

    /// Resume at `pc`.
    #[inline]
    #[allow(dead_code)] // S7: the contract suite and the user ABI (A5)
    pub fn set_pc(&mut self, pc: u64) {
        self.rip = pc;
    }

    /// Resume with the stack pointer at `sp`.
    #[inline]
    #[allow(dead_code)] // S7: the contract suite and the user ABI (A5)
    pub fn set_sp(&mut self, sp: u64) {
        self.rsp = sp;
    }

    /// The processor flags word (diagnostics; resumes sanitise it).
    #[inline]
    pub fn flags(&self) -> u64 {
        self.rflags
    }

    /// Replace the flags word (`harden::sanitize_regs` writes the
    /// sanitised one back).
    #[inline]
    pub fn set_flags(&mut self, flags: u64) {
        self.rflags = flags;
    }

    /// The syscall number register.
    #[inline]
    #[allow(dead_code)] // S7: the contract suite and the user ABI (A5)
    pub fn syscall_nr(&self) -> u64 {
        self.rax
    }

    /// Syscall argument `n` (0-based, up to 5) as the Linux convention
    /// passes it: `rdi rsi rdx r10 r8 r9`. Out of range reads as zero.
    #[inline]
    #[allow(dead_code)] // S7: the contract suite and the user ABI (A5)
    pub fn arg(&self, n: usize) -> u64 {
        match n {
            0 => self.rdi,
            1 => self.rsi,
            2 => self.rdx,
            3 => self.r10,
            4 => self.r8,
            5 => self.r9,
            _ => 0,
        }
    }

    /// The return-value register (what a restored context returns with).
    #[inline]
    pub fn ret(&self) -> u64 {
        self.rax
    }

    /// Store a syscall's (or a `clone` child's) return value.
    #[inline]
    pub fn set_ret(&mut self, value: u64) {
        self.rax = value;
    }

    /// Issue the interrupted syscall `nr` again on resume: back over the
    /// `syscall` instruction (two bytes, `0f 05`) with the number restored.
    /// On x86-64 the result register is the number's (`rax`), so [`ret`]
    /// reads `nr` afterwards, which the return path then loads.
    ///
    /// A backend whose return register is also the first argument (aarch64's
    /// `x0`, riscv64's `a0`) must instead put back the argument registers
    /// as the call entered with them, as Linux keeps `orig_x0`: the result
    /// has overwritten that register by now. Its gate captures them at entry
    /// where `arch::trap::syscall::context` reads the context.
    ///
    /// [`ret`]: Self::ret
    #[inline]
    pub fn restart_syscall(&mut self, nr: u64) {
        /// `syscall` is two bytes (`0f 05`).
        const SYSCALL_LEN: u64 = 2;
        self.rip -= SYSCALL_LEN;
        self.rax = nr;
    }

    /// Enter a signal handler: resume at `pc` on the stack `sp` with the
    /// handler's three arguments (`sig`, `siginfo *`, `ucontext *`; a
    /// native handler takes only the first). `rest` is `None` to leave the
    /// second and third argument registers as they were. `ret` is where the
    /// handler returns to (the restorer, or the interrupted instruction for
    /// a native frame); a CPU that returns through a link register puts it
    /// there. x86-64 ignores it: `ret` pops the return address from the
    /// stack, and the frame already holds it at `sp` (`pretcode`, `old_rip`).
    #[inline]
    pub fn enter_handler(
        &mut self,
        pc: u64,
        sp: u64,
        ret: u64,
        sig: u64,
        rest: Option<(u64, u64)>,
    ) {
        let _ = ret;
        self.rip = pc;
        self.rsp = sp;
        self.rdi = sig;
        if let Some((info, ucontext)) = rest {
            self.rsi = info;
            self.rdx = ucontext;
        }
    }
}
