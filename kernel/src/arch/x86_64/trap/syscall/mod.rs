//! The gate-neutral face of the syscall gate (S7): what the kernel reads
//! and rewrites of the in-progress syscall's user registers, always from the
//! task's own saved frame (never a per-CPU copy, which another task may
//! overwrite while this one is blocked in the call). On x86-64 the frame is
//! what `linux_syscall_entry` (`entry.rs`) pushed on the task's kernel
//! stack; `context` serves `clone`'s first frame, signal delivery and
//! `rt_sigreturn`, `set_context` and `set_entry` where the call returns
//! somewhere else (a signal handler, `rt_sigreturn`, an `execve` image).

mod entry;

use entry::syscall_stack;
#[cfg(not(lazyos_tests))]
use entry::ENTRY_PUSHED_QWORDS;
pub(in crate::arch::x86_64) use entry::{init, set_kernel_stack};
#[cfg(lazyos_tests)]
pub use entry::{
    probe_entry, ENTRY_CALL_PAD, ENTRY_PUSHED_QWORDS, STAR_SYSCALL_BASE, STAR_SYSRET_BASE,
};

use super::UserContext;

/// What `linux_syscall_entry` pushed on the task's kernel stack, from the
/// lowest word (`rsp` after the pushes) up to the stack top. The return path
/// reloads every register from here, so it is the task's own record of its
/// user registers, which no other task can overwrite while this one is
/// blocked in the call.
#[repr(C)]
struct SyscallFrame {
    /// The full-return slots ([`set_context`]): user `r11`, user
    /// `rcx`, then the flag that selects the `iretq` exit.
    full_r11: u64,
    full_rcx: u64,
    full: u64,
    r10: u64,
    r9: u64,
    r8: u64,
    rdx: u64,
    rsi: u64,
    rdi: u64,
    rbx: u64,
    rbp: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,
    rip: u64,
    rflags: u64,
    rsp: u64,
}

const _: () = assert!(core::mem::size_of::<SyscallFrame>() == ENTRY_PUSHED_QWORDS as usize * 8);

/// The frame a syscall entry leaves just below the kernel stack top `top`.
fn frame_below(top: u64) -> *mut SyscallFrame {
    (top - core::mem::size_of::<SyscallFrame>() as u64) as *mut SyscallFrame
}

/// The in-progress syscall's frame on the current task's kernel stack.
fn syscall_frame() -> *mut SyscallFrame {
    frame_below(syscall_stack())
}

/// The interrupted user context of the in-progress syscall, from the task's
/// own kernel stack. `rax` is passed in (the syscall result the return path
/// holds). `rcx`/`r11` hold what `syscall` left there (the resume address
/// and flags) unless a context restored in this same syscall (an
/// `rt_sigreturn` with another signal pending) put the interrupted code's
/// own values in the full-return slots: a frame built now must carry those.
pub fn context(rax: u64) -> UserContext {
    // SAFETY: inside the current task's syscall, the entry stub's pushes sit
    // right below this CPU's syscall stack top, on the task's own stack.
    unsafe { context_below(syscall_stack(), rax) }
}

/// [`context`] read from the task whose kernel stack ends at `kstack_top`
/// (`clone` and `fork` name their creator's own stack, not this CPU's
/// syscall stack, which is only the creator's while it is in a syscall).
/// A task that is in no syscall gets whatever its stack top holds.
///
/// # Safety
/// `kstack_top` is the top of a live kernel stack, which stays allocated
/// for the call.
pub unsafe fn context_below(kstack_top: u64, rax: u64) -> UserContext {
    // SAFETY: the caller's contract: the frame's 144 bytes are the top of
    // that stack; a plain read of them.
    let f = unsafe { frame_below(kstack_top).read_volatile() };
    let (rcx, r11) = if f.full != 0 {
        (f.full_rcx, f.full_r11)
    } else {
        (f.rip, f.rflags)
    };
    UserContext {
        r15: f.r15,
        r14: f.r14,
        r13: f.r13,
        r12: f.r12,
        r11,
        r10: f.r10,
        r9: f.r9,
        r8: f.r8,
        rbp: f.rbp,
        rdi: f.rdi,
        rsi: f.rsi,
        rdx: f.rdx,
        rcx,
        rbx: f.rbx,
        rax,
        rip: f.rip,
        rsp: f.rsp,
        rflags: f.rflags,
    }
}

/// Make the in-progress syscall return into `ctx` (a signal handler's entry,
/// or the context `rt_sigreturn` restores) instead of its caller. The flags
/// are sanitised here, the one sink both paths use; `rcx` and `r11` come
/// back as `ctx` has them (the exit takes `iretq`, since `sysretq` would
/// overwrite them), so a nested delivery or a `clone` sees the new context
/// rather than the syscall's. `rax` is the caller's to return.
pub fn set_context(ctx: &UserContext) {
    let rflags = super::sanitize_flags(ctx.rflags);
    let frame = syscall_frame();
    // SAFETY: as in `context`.
    unsafe {
        let mut f = frame.read_volatile();
        f.full_r11 = ctx.r11;
        f.full_rcx = ctx.rcx;
        f.full = 1;
        f.r10 = ctx.r10;
        f.r9 = ctx.r9;
        f.r8 = ctx.r8;
        f.rdx = ctx.rdx;
        f.rsi = ctx.rsi;
        f.rdi = ctx.rdi;
        f.rbx = ctx.rbx;
        f.rbp = ctx.rbp;
        f.r12 = ctx.r12;
        f.r13 = ctx.r13;
        f.r14 = ctx.r14;
        f.r15 = ctx.r15;
        f.rip = ctx.rip;
        f.rflags = rflags;
        f.rsp = ctx.rsp;
        frame.write_volatile(f);
    }
}

/// The user stack pointer the in-progress syscall entered with, from the
/// task's own kernel stack (a task that blocked inside the syscall cannot
/// observe another task's).
pub fn user_sp() -> u64 {
    // SAFETY: as in `context`.
    unsafe { core::ptr::addr_of!((*syscall_frame()).rsp).read_volatile() }
}

/// Make the in-progress syscall (an `execve`) return into a fresh program:
/// at `pc` with the stack at `sp` and interrupts enabled, instead of to its
/// caller. The entry stub pushed `[user_rsp, rflags, rip]` just below the
/// current kernel-stack top.
pub fn set_entry(pc: u64, sp: u64) {
    /// IF and the always-one bit 1.
    const ENTRY_FLAGS: u64 = 0x202;
    let frame = syscall_frame();
    // SAFETY: inside the syscall, on this task's stack (`context`).
    unsafe {
        let mut f = frame.read_volatile();
        f.rip = pc;
        f.rflags = ENTRY_FLAGS;
        f.rsp = sp;
        frame.write_volatile(f);
    }
}

/// Test builds: put `pc` where the `syscall` entry leaves the user pc
/// (`rip`, 24 bytes below the top) on the kernel stack ending at
/// `kstack_top`, as a task parked inside a syscall has it.
///
/// # Safety
/// The top of that stack must be memory nobody reads or runs on meanwhile.
#[cfg(lazyos_tests)]
pub unsafe fn set_parked_pc(kstack_top: u64, pc: u64) {
    let at = kstack_top - core::mem::size_of::<SyscallFrame>() as u64
        + core::mem::offset_of!(SyscallFrame, rip) as u64;
    // SAFETY: the caller's contract.
    unsafe { core::ptr::write_volatile(at as *mut u64, pc) };
}
