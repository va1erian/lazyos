//! [`TrapFrame`]: the registers an entry stub saved on a task's kernel stack,
//! seen through accessors that hide where each word sits.
//!
//! Three stubs leave three layouts (docs/architecture/tasks.md, "Entry stub
//! contract"), all with the CPU's interrupt frame `RIP CS RFLAGS RSP SS` on
//! top:
//!
//! - **saved**: the scheduler gates and `#DE`/`#UD`: 15 general registers
//!   (`r15` at word 0 .. `rax` at word 14), then the interrupt frame;
//! - **with an error code**: `#PF` and `#GP`: the same, with the CPU's error
//!   code at word 15 before the interrupt frame;
//! - **native syscall**: `int 0x80` saves only `rax r10 r9 r8 rdx rsi rdi`
//!   (`rax` at word 0), then the interrupt frame.
//!
//! The stubs are not reshaped to share one layout: their push sequences are
//! the contract, and widening the native gate would cost every Messenger
//! call. A frame is kernel-owned memory (plan rule 4): no accessor reads
//! user memory.

use super::UserContext;

/// Which stub saved a frame (see the module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    Saved,
    WithError,
    NativeSyscall,
}

/// General registers a saved frame holds, before the interrupt frame.
const SAVED_GP: usize = 15;
/// General registers the native syscall gate saves.
const NATIVE_GP: usize = 7;

/// Word indices of the registers a syscall reads in each layout:
/// `rax rdi rsi rdx r10 r8 r9`.
const SAVED_SYSCALL: [usize; 7] = [14, 9, 10, 11, 5, 7, 6];
const NATIVE_SYSCALL: [usize; 7] = [0, 6, 5, 4, 1, 3, 2];

/// A frame an entry stub saved, by its base (the stub's `rsp` at the call).
/// Copyable: it names memory on a kernel stack, it does not own it.
#[derive(Clone, Copy, Debug)]
pub struct TrapFrame {
    base: u64,
    layout: Layout,
}

impl TrapFrame {
    /// A frame in the saved layout: the scheduler gates', `#DE`'s and
    /// `#UD`'s, and the first frame of every task (`exec::new_context`).
    ///
    /// # Safety
    /// `base` must point at such a frame on a kernel stack (20 words), which
    /// stays mapped and is not written by anyone else while this is used.
    #[inline]
    pub const unsafe fn saved(base: u64) -> Self {
        Self {
            base,
            layout: Layout::Saved,
        }
    }

    /// A frame with the CPU's error code (`#PF`, `#GP`).
    ///
    /// # Safety
    /// As [`saved`](Self::saved), with 21 words.
    #[inline]
    pub const unsafe fn with_error(base: u64) -> Self {
        Self {
            base,
            layout: Layout::WithError,
        }
    }

    /// The native syscall gate's frame (`int 0x80`).
    ///
    /// # Safety
    /// As [`saved`](Self::saved), with 12 words.
    #[inline]
    pub(in crate::arch) const unsafe fn native_syscall(base: u64) -> Self {
        Self {
            base,
            layout: Layout::NativeSyscall,
        }
    }

    /// The frame's base address (what the stub resumes from).
    #[inline]
    pub fn base(&self) -> u64 {
        self.base
    }

    /// Index of the saved `RIP`, the first word of the interrupt frame.
    #[inline]
    fn pc_index(&self) -> usize {
        match self.layout {
            Layout::Saved => SAVED_GP,
            Layout::WithError => SAVED_GP + 1,
            Layout::NativeSyscall => NATIVE_GP,
        }
    }

    #[inline]
    fn word(&self, index: usize) -> u64 {
        // SAFETY: the constructor's contract: the whole frame is mapped
        // kernel memory nobody else writes meanwhile.
        unsafe { core::ptr::read_volatile((self.base + index as u64 * 8) as *const u64) }
    }

    #[inline]
    fn put(&self, index: usize, value: u64) {
        // SAFETY: as in `word`.
        unsafe { core::ptr::write_volatile((self.base + index as u64 * 8) as *mut u64, value) }
    }

    /// The interrupted program counter.
    #[inline]
    pub fn pc(&self) -> u64 {
        self.word(self.pc_index())
    }

    /// The interrupted stack pointer.
    #[inline]
    pub fn sp(&self) -> u64 {
        self.word(self.pc_index() + 3)
    }

    /// The interrupted flags word (diagnostics).
    #[inline]
    pub fn flags(&self) -> u64 {
        self.word(self.pc_index() + 2)
    }

    /// The saved code segment selector: the entry lock's and the fault
    /// handlers' input (`sync::entry`, `arch::fault::from_user`).
    #[inline]
    pub(in crate::arch) fn segment(&self) -> u64 {
        self.word(self.pc_index() + 1)
    }

    /// Set the code and stack segments the frame resumes with (a first
    /// frame: user or kernel mode).
    #[inline]
    pub(in crate::arch) fn set_segments(&self, code: u64, stack: u64) {
        self.put(self.pc_index() + 1, code);
        self.put(self.pc_index() + 4, stack);
    }

    /// Set only the code segment (tests turn a user frame into a kernel one).
    #[cfg(lazyos_tests)]
    #[inline]
    pub(in crate::arch) fn set_segment(&self, code: u64) {
        self.put(self.pc_index() + 1, code);
    }

    /// Whether the frame was saved from user mode (resumes in user mode).
    #[inline]
    pub fn user_mode(&self) -> bool {
        super::super::fault::from_user(self.segment())
    }

    /// The CPU's error code (`#PF`, `#GP`); zero for other layouts.
    #[inline]
    pub fn error_code(&self) -> u64 {
        match self.layout {
            Layout::WithError => self.word(SAVED_GP),
            _ => 0,
        }
    }

    #[inline]
    fn syscall_words(&self) -> &'static [usize; 7] {
        match self.layout {
            Layout::NativeSyscall => &NATIVE_SYSCALL,
            _ => &SAVED_SYSCALL,
        }
    }

    /// The syscall number.
    #[inline]
    pub fn syscall_nr(&self) -> u64 {
        self.word(self.syscall_words()[0])
    }

    /// Syscall argument `n` (0-based, up to 5); out of range reads as zero.
    #[inline]
    pub fn arg(&self, n: usize) -> u64 {
        match self.syscall_words().get(n + 1) {
            Some(&index) => self.word(index),
            None => 0,
        }
    }

    /// Store the value the interrupted code sees returned.
    #[inline]
    pub fn set_ret(&self, value: u64) {
        self.put(self.syscall_words()[0], value);
    }

    /// The full user context of a saved frame (not the native syscall's,
    /// which holds only the argument registers).
    pub fn user_context(&self) -> UserContext {
        debug_assert!(self.layout != Layout::NativeSyscall);
        let w = |i| self.word(i);
        let pc = self.pc_index();
        UserContext {
            r15: w(0),
            r14: w(1),
            r13: w(2),
            r12: w(3),
            r11: w(4),
            r10: w(5),
            r9: w(6),
            r8: w(7),
            rbp: w(8),
            rdi: w(9),
            rsi: w(10),
            rdx: w(11),
            rcx: w(12),
            rbx: w(13),
            rax: w(14),
            rip: w(pc),
            rflags: w(pc + 2),
            rsp: w(pc + 3),
        }
    }

    /// Rewrite the frame from `ctx`; the inverse of
    /// [`user_context`](Self::user_context). The flags word is written as
    /// given: a context built from user memory is sanitised where it is
    /// parsed (`sanitize_flags`).
    pub fn set_user_context(&self, ctx: &UserContext) {
        debug_assert!(self.layout != Layout::NativeSyscall);
        let gp = [
            ctx.r15, ctx.r14, ctx.r13, ctx.r12, ctx.r11, ctx.r10, ctx.r9, ctx.r8, ctx.rbp, ctx.rdi,
            ctx.rsi, ctx.rdx, ctx.rcx, ctx.rbx, ctx.rax,
        ];
        for (i, value) in gp.into_iter().enumerate() {
            self.put(i, value);
        }
        let pc = self.pc_index();
        self.put(pc, ctx.rip);
        self.put(pc + 2, ctx.rflags);
        self.put(pc + 3, ctx.rsp);
    }

    /// Resume at `pc` (a fault handler's recovery path).
    #[inline]
    pub fn set_pc(&self, pc: u64) {
        self.put(self.pc_index(), pc);
    }
}
