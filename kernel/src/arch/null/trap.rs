//! Traps (S7) with no CPU behind them: a user thread's registers
//! ([`UserContext`], which holds none here), the frame an entry saved
//! ([`TrapFrame`]) and the syscall gate's view of the call in progress.

/// Flags as a return to user mode may safely load them.
pub const fn sanitize_flags(flags: u64) -> u64 {
    flags
}

/// The vector a device line's interrupt arrives on is this plus the line.
pub const LINE_VECTOR_BASE: u64 = 32;

/// Whether an interrupt handler is installed for `vector`.
pub fn vector_present(_vector: u64) -> bool {
    unimplemented!()
}

/// The user registers at a delivery boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserContext {}

impl UserContext {
    /// A context whose every register holds a different value derived from
    /// `seed` (the contract suite's frame round trips).
    #[cfg(lazyos_tests)]
    pub fn pattern(_seed: u64) -> Self {
        unimplemented!()
    }

    /// The address the thread resumes at.
    #[inline]
    pub fn pc(&self) -> u64 {
        unimplemented!()
    }

    /// The thread's stack pointer.
    #[inline]
    pub fn sp(&self) -> u64 {
        unimplemented!()
    }

    /// Resume at `pc`.
    #[inline]
    pub fn set_pc(&mut self, _pc: u64) {
        unimplemented!()
    }

    /// Resume with the stack at `sp`.
    #[inline]
    pub fn set_sp(&mut self, _sp: u64) {
        unimplemented!()
    }

    /// The flags register.
    #[inline]
    pub fn flags(&self) -> u64 {
        unimplemented!()
    }

    /// Replace the flags register (already sanitised).
    #[inline]
    pub fn set_flags(&mut self, _flags: u64) {
        unimplemented!()
    }

    /// The syscall number of the call this context made.
    #[inline]
    pub fn syscall_nr(&self) -> u64 {
        unimplemented!()
    }

    /// Syscall argument `n` (0 to 5).
    #[inline]
    pub fn arg(&self, _n: usize) -> u64 {
        unimplemented!()
    }

    /// The syscall's return value.
    #[inline]
    pub fn ret(&self) -> u64 {
        unimplemented!()
    }

    /// Set the syscall's return value.
    #[inline]
    pub fn set_ret(&mut self, _value: u64) {
        unimplemented!()
    }

    /// Make the context re-issue syscall `nr` when it resumes.
    #[inline]
    pub fn restart_syscall(&mut self, _nr: u64) {
        unimplemented!()
    }

    /// Enter a signal handler at `pc` on the stack `sp`, returning to `ret`,
    /// with its arguments.
    #[inline]
    pub fn enter_handler(
        &mut self,
        _pc: u64,
        _sp: u64,
        _ret: u64,
        _sig: u64,
        _rest: Option<(u64, u64)>,
    ) {
        unimplemented!()
    }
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
    /// `base` must point at such a frame, as the x86-64 backend's.
    #[inline]
    pub const unsafe fn saved(base: u64) -> Self {
        Self { base }
    }

    /// A frame an exception with an error code saved.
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

    /// The interrupted address.
    pub fn pc(&self) -> u64 {
        unimplemented!()
    }

    /// The interrupted stack pointer.
    pub fn sp(&self) -> u64 {
        unimplemented!()
    }

    /// The interrupted flags.
    pub fn flags(&self) -> u64 {
        unimplemented!()
    }

    /// Whether the frame resumes user mode.
    pub fn user_mode(&self) -> bool {
        unimplemented!()
    }

    /// The exception's error code.
    pub fn error_code(&self) -> u64 {
        unimplemented!()
    }

    /// The syscall number.
    pub fn syscall_nr(&self) -> u64 {
        unimplemented!()
    }

    /// Syscall argument `n` (0 to 5).
    pub fn arg(&self, _n: usize) -> u64 {
        unimplemented!()
    }

    /// Set the syscall's return value.
    pub fn set_ret(&self, _value: u64) {
        unimplemented!()
    }

    /// The user registers the frame holds.
    pub fn user_context(&self) -> UserContext {
        unimplemented!()
    }

    /// Make the frame resume with `ctx`.
    pub fn set_user_context(&self, _ctx: &UserContext) {
        unimplemented!()
    }

    /// Resume at `pc`.
    pub fn set_pc(&self, _pc: u64) {
        unimplemented!()
    }
}

/// The syscall gate's view of the call in progress, from the task's own
/// saved frame.
pub mod syscall {
    use super::UserContext;

    /// The interrupted user context of the in-progress syscall, returning
    /// `ret`.
    pub fn context(_ret: u64) -> UserContext {
        unimplemented!()
    }

    /// The in-progress syscall context of the task whose kernel stack tops
    /// at `kstack_top`.
    ///
    /// # Safety
    ///
    /// `kstack_top` must be a live task's, parked inside a syscall.
    pub unsafe fn context_below(_kstack_top: u64, _ret: u64) -> UserContext {
        unimplemented!()
    }

    /// Make the in-progress syscall return into `ctx`.
    pub fn set_context(_ctx: &UserContext) {
        unimplemented!()
    }

    /// The in-progress syscall's user stack pointer.
    pub fn user_sp() -> u64 {
        unimplemented!()
    }

    /// Make the in-progress syscall return to `pc` with the stack at `sp`.
    pub fn set_entry(_pc: u64, _sp: u64) {
        unimplemented!()
    }

    /// Make the task parked in a syscall below `kstack_top` resume at `pc`.
    ///
    /// # Safety
    ///
    /// As [`context_below`].
    pub unsafe fn set_parked_pc(_kstack_top: u64, _pc: u64) {
        unimplemented!()
    }
}
