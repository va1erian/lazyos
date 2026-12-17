//! Placing and building the Linux and native signal frames, and
//! `saved_frame` (a task's saved frame as an `arch::trap::TrapFrame`). Both
//! frames' bytes are the CPU's (`process::linux::abi`,
//! `process::native::abi`); where they go, and the `siginfo_t` (the generic
//! layout), are decided here.

use super::*;
use crate::arch::trap::TrapFrame;
use crate::process::linux::abi;
use crate::process::native::abi as native_abi;

// ---------------------------------------------------------------------------
// Linux signal frames (`struct rt_sigframe`)
// ---------------------------------------------------------------------------

/// The CPU's red zone below the interrupted stack pointer, which both
/// personalities' frames leave alone.
use crate::arch::psabi::RED_ZONE;

/// Result of laying a handler frame on the user stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameResult {
    /// Entry point the task resumes at.
    pub pc: u64,
    /// Stack pointer the handler runs with (points at `pretcode`).
    pub sp: u64,
    /// Where the handler returns to: the restorer of a Linux frame, the
    /// interrupted instruction of a native one.
    pub ret: u64,
    /// Address of the `siginfo_t` passed to an `SA_SIGINFO` handler.
    pub info: u64,
    /// Address of the `ucontext_t` passed to an `SA_SIGINFO` handler.
    pub ucontext: u64,
}

pub(super) fn write_u64(addr: u64, value: u64) {
    // Safety: the caller works within a mapped user stack.
    unsafe { user_ptr::write::<u64>(addr, value) };
}

pub(super) fn write_u32(addr: u64, value: u32) {
    // Safety: the caller works within a mapped user stack.
    unsafe { user_ptr::write::<u32>(addr, value) };
}

pub(super) fn write_i32(addr: u64, value: i32) {
    // Safety: the caller works within a mapped user stack.
    unsafe { user_ptr::write::<i32>(addr, value) };
}

/// Line up the frame below `stack_top`, leaving the red zone free, at the
/// handler-entry alignment `pretcode` needs (it plays the return address of a
/// `call`). `None` when the stack cannot hold it (tiny `rsp`, or not a user
/// address).
pub fn frame_base(stack_top: u64) -> Option<u64> {
    let fp = fp_state_below(stack_top)?;
    harden::handler_frame_below(fp, abi::FRAME_SIZE)
}

/// Where the FP state (`struct _fpstate`, `abi::fp_frame_size` bytes) goes: below the red
/// zone, aligned as the CPU's save instruction needs (`fpu::IMAGE_ALIGN`), above
/// the frame (the handler's stack grows down from the frame, so the image
/// cannot sit below it). Page zero is never user memory.
pub fn fp_state_below(stack_top: u64) -> Option<u64> {
    if stack_top > crate::mem::USER_END {
        return None;
    }
    let align = crate::arch::fpu::IMAGE_ALIGN as u64;
    let top = stack_top.checked_sub(RED_ZONE + abi::fp_frame_size())? & !(align - 1);
    (top >= harden::MIN_FRAME_ADDR).then_some(top)
}

/// Build the Linux `rt_sigframe` at the top of `stack_top`. Writes the
/// restorer pointer, `ucontext_t` (with the interrupted registers and the
/// pre-handler mask) and `siginfo_t`, and returns the handler's entry context.
/// The action's `sa_mask` composition is done by the caller before it calls
/// this: `saved_mask` is what `rt_sigreturn` will restore. `mask` and
/// `saved_mask` are in kernel bit order; both are translated to Linux
/// `sigset_t` bit order as they are written into the frame. `None` when the
/// frame does not fit below `stack_top`.
#[cfg(lazyos_tests)]
#[allow(clippy::too_many_arguments)] // each field is independently meaningful ABI-frame state
pub fn build_linux_frame(
    stack_top: u64,
    regs: &UserContext,
    sig: u8,
    handler: u64,
    flags: u64,
    restorer: u64,
    mask: u64,
    saved_mask: u64,
    info: &SigInfo,
) -> Option<FrameResult> {
    let fp = crate::arch::fpu::capture(current());
    build_linux_frame_fp(
        stack_top, regs, sig, handler, flags, restorer, mask, saved_mask, info, &fp,
    )
}

/// The frame builder, with the interrupted task's FP state given: the live
/// registers belong to the task on the CPU, which is not always the one the
/// timer sweep delivers to.
#[allow(clippy::too_many_arguments)] // each field is independently meaningful ABI-frame state
pub fn build_linux_frame_fp(
    stack_top: u64,
    regs: &UserContext,
    sig: u8,
    handler: u64,
    flags: u64,
    restorer: u64,
    mask: u64,
    saved_mask: u64,
    info: &SigInfo,
    fp: &crate::arch::fpu::FpState,
) -> Option<FrameResult> {
    let fp_addr = fp_state_below(stack_top)?;
    let frame = frame_base(stack_top)?;
    let masks = (
        kernel_to_linux_sigset(mask),
        kernel_to_linux_sigset(saved_mask),
    );
    let encoded = abi::encode(frame, fp_addr, regs, restorer, masks, fp);
    // siginfo_t.
    let si = encoded.info;
    write_i32(si, sig as i32);
    write_i32(si + 4, 0);
    write_i32(si + 8, info.code);
    write_u32(si + 12, 0);
    if is_fault_info(sig, info.code) {
        write_u64(si + 16, info.addr);
    } else {
        write_u32(si + 16, info.pid as u32);
        write_u32(si + 20, info.uid);
        if info.code == SI_TIMER {
            write_u64(si + 24, info.addr);
        }
    }

    // SIG_DFL/SIG_IGN cannot be reached here (the shim replaces them with a
    // Default/Ignore disposition), so `handler` is a real user address.
    let _ = (flags, SIG_DFL, SIG_IGN);
    Some(FrameResult {
        pc: handler,
        sp: frame,
        ret: restorer,
        info: si,
        ucontext: encoded.ucontext,
    })
}

/// Where a native frame (`process::native::abi`) goes below `stack_top`,
/// past the red zone: its return address is what a bare `ret` pops, so it
/// is aligned as for `call`. `None` when the stack cannot hold it.
pub(super) fn native_frame_base(stack_top: u64) -> Option<u64> {
    harden::handler_frame_below(stack_top, RED_ZONE + native_abi::FRAME_SIZE)
}

/// The native frame for `regs` and `sig` below `stack_top`: the handler
/// starts on it and returns to the interrupted instruction (register state
/// is not restored; native programs have no restorer yet). The bytes are
/// the CPU's (`process::native::abi`).
pub fn build_native_frame(stack_top: u64, regs: &UserContext, sig: u8) -> Option<FrameResult> {
    let frame = native_frame_base(stack_top)?;
    native_abi::encode(frame, regs, sig);
    Some(FrameResult {
        pc: 0, // filled by the caller with the handler address
        sp: frame,
        ret: regs.pc(),
        info: 0,
        ucontext: 0,
    })
}

/// Parse a native frame back, as a native sigreturn would. Used by the
/// in-kernel round-trip tests until a native `sigreturn` syscall exists.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn parse_native_frame(frame: u64) -> (UserContext, u8) {
    native_abi::decode(frame)
}

// ---------------------------------------------------------------------------
// Saved task frames
// ---------------------------------------------------------------------------

/// The frame a switched-out task resumes from: its `Task::frame`, in the
/// saved layout (`arch::exec`).
///
/// # Safety
///
/// `base` must be a whole frame in that layout that stays put while the
/// result is used: the `Task::frame` of a task that is not running, read
/// with the task table held and interrupts off, or the frame a gate just
/// handed its handler.
pub(crate) unsafe fn saved_frame(base: u64) -> TrapFrame {
    // SAFETY: the caller's contract above.
    unsafe { TrapFrame::saved(base) }
}
