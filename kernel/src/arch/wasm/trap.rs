//! Traps (S7) on WebAssembly. A program cannot be interrupted and has no
//! registers the kernel can see: it enters the kernel only by calling its
//! `lazyos.syscall` import (docs/arch-abstraction-plan.md 5.2). What the
//! neutral kernel calls a user context is therefore the call's own words:
//! the number, six arguments, the result, and the place the program resumes
//! (`pc`, a count of calls, so a restart can step it back) with its stack
//! pointer (the program's `__stack_pointer` global). A frame is that
//! context in kernel memory, at the top of a kernel stack, as on x86-64.

/// Flags as a return to user mode may safely load them: there are none.
pub const fn sanitize_flags(flags: u64) -> u64 {
    flags
}

/// The vector a device line's interrupt arrives on is this plus the line.
pub const LINE_VECTOR_BASE: u64 = 32;

/// Whether an interrupt handler is installed for `vector`: only the tick's
/// (vector 32, line 0's), which the backend delivers itself (`irq`).
pub fn vector_present(vector: u64) -> bool {
    vector == LINE_VECTOR_BASE
}

/// The user context at a delivery boundary: a syscall's words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct UserContext {
    pc: u64,
    sp: u64,
    flags: u64,
    nr: u64,
    args: [u64; 6],
    ret: u64,
}

impl UserContext {
    /// A context whose every word holds a different value derived from
    /// `seed` (the contract suite's frame round trips).
    #[cfg(lazyos_tests)]
    pub fn pattern(seed: u64) -> Self {
        let word = |index: u64| seed.wrapping_add(index.wrapping_mul(0x0101_0101_0101_0101));
        Self {
            pc: word(1),
            sp: word(2),
            flags: word(3),
            nr: word(4),
            args: [word(5), word(6), word(7), word(8), word(9), word(10)],
            ret: word(11),
        }
    }

    /// The context of a program's call: syscall `nr` with `args`, resuming
    /// at `pc` (`program::syscall`).
    pub(super) fn call(pc: u64, nr: u64, args: [u64; 6]) -> Self {
        Self {
            pc,
            nr,
            args,
            ..Self::default()
        }
    }

    /// Where the program resumes.
    #[inline]
    pub fn pc(&self) -> u64 {
        self.pc
    }

    /// The program's stack pointer.
    #[inline]
    pub fn sp(&self) -> u64 {
        self.sp
    }

    /// Resume at `pc`.
    #[inline]
    pub fn set_pc(&mut self, pc: u64) {
        self.pc = pc;
    }

    /// Resume with the stack at `sp`.
    #[inline]
    pub fn set_sp(&mut self, sp: u64) {
        self.sp = sp;
    }

    /// The flags word (nothing reads it on this CPU).
    #[inline]
    pub fn flags(&self) -> u64 {
        self.flags
    }

    /// Replace the flags word.
    #[inline]
    pub fn set_flags(&mut self, flags: u64) {
        self.flags = flags;
    }

    /// The syscall number of the call this context made.
    #[inline]
    pub fn syscall_nr(&self) -> u64 {
        self.nr
    }

    /// Syscall argument `n` (0 to 5); 0 past them.
    #[inline]
    pub fn arg(&self, n: usize) -> u64 {
        self.args.get(n).copied().unwrap_or(0)
    }

    /// The syscall's return value.
    #[inline]
    pub fn ret(&self) -> u64 {
        self.ret
    }

    /// Set the syscall's return value.
    #[inline]
    pub fn set_ret(&mut self, value: u64) {
        self.ret = value;
    }

    /// Make the context re-issue syscall `nr`: one call back.
    #[inline]
    pub fn restart_syscall(&mut self, nr: u64) {
        self.pc = self.pc.wrapping_sub(1);
        self.nr = nr;
    }

    /// Enter a signal handler at `pc` (a function table index) on the stack
    /// `sp`, returning to `ret`, with its arguments in the argument words.
    #[inline]
    pub fn enter_handler(
        &mut self,
        pc: u64,
        sp: u64,
        _ret: u64,
        sig: u64,
        rest: Option<(u64, u64)>,
    ) {
        self.pc = pc;
        self.sp = sp;
        self.args[0] = sig;
        if let Some((info, ucontext)) = rest {
            self.args[1] = info;
            self.args[2] = ucontext;
        }
    }
}

/// A saved frame: the user context, whether it resumes user mode, and
/// whether it is a context no Worker has run yet (`exec`'s new contexts,
/// which `threads` starts a Worker for).
#[derive(Clone, Copy, Debug, Default)]
#[repr(C)]
pub(super) struct Frame {
    pub ctx: UserContext,
    pub user: u64,
    pub error: u64,
    pub fresh: u64,
}

// A frame fits the space `exec::FRAME_BYTES` reserves for it.
const _: () = assert!(core::mem::size_of::<Frame>() as u64 <= super::exec::FRAME_BYTES);

/// The frame at `base`: a kernel address or the pointer Rust holds for it
/// (a 64-bit kernel address keeps its memory offset in the low 32 bits,
/// `layout`).
pub(super) fn frame_at(base: u64) -> *mut Frame {
    base as usize as *mut Frame
}

/// A frame an entry saved, by its base.
#[derive(Clone, Copy, Debug)]
pub struct TrapFrame {
    base: u64,
}

impl TrapFrame {
    /// A frame in the saved layout.
    ///
    /// # Safety
    ///
    /// `base` must point at such a frame, live as long as this value.
    #[inline]
    pub const unsafe fn saved(base: u64) -> Self {
        Self { base }
    }

    /// A frame an exception with an error code saved (the same layout).
    ///
    /// # Safety
    ///
    /// As [`TrapFrame::saved`].
    #[inline]
    pub const unsafe fn with_error(base: u64) -> Self {
        Self { base }
    }

    /// The frame's base.
    pub fn base(&self) -> u64 {
        self.base
    }

    fn read(&self) -> Frame {
        // SAFETY: `saved`'s contract: `base` is a live frame.
        unsafe { frame_at(self.base).read() }
    }

    fn update(&self, f: impl FnOnce(&mut Frame)) {
        let mut frame = self.read();
        f(&mut frame);
        // SAFETY: as in `read`; the frame is plain data.
        unsafe { frame_at(self.base).write(frame) };
    }

    /// The interrupted place.
    pub fn pc(&self) -> u64 {
        self.read().ctx.pc
    }

    /// The interrupted stack pointer.
    pub fn sp(&self) -> u64 {
        self.read().ctx.sp
    }

    /// The interrupted flags word.
    pub fn flags(&self) -> u64 {
        self.read().ctx.flags
    }

    /// Whether the frame resumes user mode.
    pub fn user_mode(&self) -> bool {
        self.read().user != 0
    }

    /// The exception's error code.
    pub fn error_code(&self) -> u64 {
        self.read().error
    }

    /// The syscall number.
    pub fn syscall_nr(&self) -> u64 {
        self.read().ctx.nr
    }

    /// Syscall argument `n` (0 to 5).
    pub fn arg(&self, n: usize) -> u64 {
        self.read().ctx.arg(n)
    }

    /// Set the syscall's return value.
    pub fn set_ret(&self, value: u64) {
        self.update(|frame| frame.ctx.ret = value);
    }

    /// The user context the frame holds.
    pub fn user_context(&self) -> UserContext {
        self.read().ctx
    }

    /// Make the frame resume with `ctx`.
    pub fn set_user_context(&self, ctx: &UserContext) {
        self.update(|frame| frame.ctx = *ctx);
    }

    /// Resume at `pc`.
    pub fn set_pc(&self, pc: u64) {
        self.update(|frame| frame.ctx.pc = pc);
    }
}

/// The syscall gate's view of the call in progress: the frame at the top
/// of the caller's kernel stack, as on x86-64.
pub mod syscall {
    use super::{frame_at, UserContext};
    use crate::arch::exec::FRAME_BYTES;
    use core::sync::atomic::{AtomicU64, Ordering};

    /// The kernel stack top of the call in progress on this CPU (0: none).
    static CURRENT: AtomicU64 = AtomicU64::new(0);

    /// The import gate records the kernel stack the call runs on; a Worker
    /// that parked puts back its own when it resumes (`gates`).
    pub(in crate::arch::wasm) fn set_current(kstack_top: u64) {
        CURRENT.store(kstack_top, Ordering::Relaxed);
    }

    /// The kernel stack top of the call in progress on this CPU (0: none).
    pub(in crate::arch::wasm) fn top() -> u64 {
        CURRENT.load(Ordering::Relaxed)
    }

    /// The frame of the call in progress.
    fn current() -> u64 {
        let top = CURRENT.load(Ordering::Relaxed);
        assert!(top != 0, "no syscall in progress on this CPU");
        top - FRAME_BYTES
    }

    /// The interrupted user context of the in-progress syscall, returning
    /// `ret`.
    pub fn context(ret: u64) -> UserContext {
        // SAFETY: the gate's frame stays live for the whole call.
        let mut ctx = unsafe { frame_at(current()).read() }.ctx;
        ctx.ret = ret;
        ctx
    }

    /// The in-progress syscall context of the task whose kernel stack tops
    /// at `kstack_top`.
    ///
    /// # Safety
    ///
    /// `kstack_top` must be a live task's, parked inside a syscall.
    pub unsafe fn context_below(kstack_top: u64, ret: u64) -> UserContext {
        // SAFETY: the caller's contract: a frame tops that stack.
        let mut ctx = unsafe { frame_at(kstack_top - FRAME_BYTES).read() }.ctx;
        ctx.ret = ret;
        ctx
    }

    /// Make the in-progress syscall return into `ctx`.
    pub fn set_context(ctx: &UserContext) {
        let frame = frame_at(current());
        // SAFETY: as in `context`.
        unsafe { (*frame).ctx = *ctx };
    }

    /// The in-progress syscall's user stack pointer.
    pub fn user_sp() -> u64 {
        context(0).sp()
    }

    /// Make the in-progress syscall return to `pc` with the stack at `sp`.
    pub fn set_entry(pc: u64, sp: u64) {
        let mut ctx = context(0);
        ctx.set_pc(pc);
        ctx.set_sp(sp);
        set_context(&ctx);
    }

    /// Make the task parked in a syscall below `kstack_top` resume at `pc`.
    ///
    /// # Safety
    ///
    /// As [`context_below`].
    pub unsafe fn set_parked_pc(kstack_top: u64, pc: u64) {
        let frame = frame_at(kstack_top - FRAME_BYTES);
        // SAFETY: the caller's contract.
        unsafe { (*frame).ctx.pc = pc };
    }
}
