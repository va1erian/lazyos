//! Validation of the user-controlled values signal delivery and `rt_sigreturn`
//! feed to the return-to-user path (issues #221 and #223).
//!
//! Two things reach `sysretq`/`iretq` from user memory: the addresses of a
//! handler frame (from `rsp`, a `sigaltstack`, a `sigaction` handler) and the
//! registers a `rt_sigreturn` frame restores. Unchecked, a small `rsp` or a
//! huge alternate stack overflows the frame arithmetic (a dev-build panic), and
//! a forged frame can make `sysretq` fault in ring 0 on an attacker-chosen
//! stack (non-canonical `rip`, the SYSRET privilege-escalation pattern) or
//! load IOPL/`IF` straight from user memory. Everything here fails closed: the
//! caller force-terminates the task with `SIGSEGV`, as Linux does when it
//! cannot build or restore a frame.

use crate::arch::psabi;
use crate::mem::USER_END;

use crate::process::linux::abi;

use super::{
    current, halt_forever, linux_sigset_to_kernel, terminate_current, UserContext, SIGSEGV,
};

/// Page 0 is never user memory, so a frame cannot legitimately start below it.
pub(crate) const MIN_FRAME_ADDR: u64 = crate::mem::PAGE_SIZE;

/// RFLAGS as a return to user mode may safely load them (`arch::trap`).
pub use crate::arch::trap::sanitize_flags as sanitize_rflags;

/// Whether `addr` lies in user space (and therefore is canonical).
pub const fn is_user_addr(addr: u64) -> bool {
    crate::mem::layout::is_user(addr)
}

/// The base of a frame of `reserve` bytes (frame plus red zone) laid out
/// below `stack_top`, aligned as the CPU aligns a stack at a call
/// (`psabi::STACK_ALIGN`), or `None` when the stack is not in user space or
/// too small: the arithmetic must not underflow on a tiny `rsp` (#223).
pub fn frame_below(stack_top: u64, reserve: u64) -> Option<u64> {
    if stack_top > USER_END {
        return None;
    }
    let base = stack_top.checked_sub(reserve)? & !(psabi::STACK_ALIGN - 1);
    (base >= MIN_FRAME_ADDR).then_some(base)
}

/// Where a handler's stack pointer points on entry: the base of a frame of
/// `reserve` bytes below `stack_top`, `psabi::CALL_BIAS` past a
/// `psabi::STACK_ALIGN` boundary. The psABI enters every function as if by
/// `call` (on x86-64, `rsp + 8` 16-aligned), and compiled handlers rely on
/// it: Rust std's `SIGSEGV` handler zeroes locals with `movaps`, which
/// raises `#GP` on a misaligned stack. Linux's `get_sigframe` does the same
/// `round_down(sp, 16) - 8`. `None` as for [`frame_below`].
pub fn handler_frame_below(stack_top: u64, reserve: u64) -> Option<u64> {
    frame_below(stack_top, reserve.checked_add(psabi::CALL_BIAS)?)
        .map(|base| base + psabi::CALL_BIAS)
}

/// The top of an enabled alternate stack, or `None` if `sp + size` wraps or
/// leaves user space.
pub fn altstack_top(sp: u64, size: u64) -> Option<u64> {
    sp.checked_add(size).filter(|top| *top <= USER_END)
}

/// Make `regs` safe to return to user mode: sanitise the flags and require the
/// resume address and stack pointer to be user addresses. `false` means the
/// context must not be resumed.
pub fn sanitize_regs(regs: &mut UserContext) -> bool {
    regs.set_flags(sanitize_rflags(regs.flags()));
    is_user_addr(regs.pc()) && is_user_addr(regs.sp())
}

/// One word of the frame, or `None` if that user memory is unreadable: an
/// unmapped frame must not read as zeros and pass for a valid context.
pub(crate) fn read_word(addr: u64) -> Option<u64> {
    crate::user_ptr::try_read::<u64>(addr).ok()
}

/// Read the interrupted context out of the `rt_sigframe` a `rt_sigreturn` was
/// entered with (`user_rsp` sits just past `pretcode`). `None` when the frame
/// address is not a user range or any word of it is unreadable; the values are *not* yet trusted, see
/// [`sanitize_regs`].
pub fn parse_frame(user_rsp: u64) -> Option<(UserContext, u64)> {
    let frame = user_rsp.checked_sub(abi::SIGRETURN_SP_OFFSET)?;
    if frame < MIN_FRAME_ADDR || !crate::mem::layout::is_user_range(frame, abi::FRAME_SIZE) {
        return None;
    }
    let (regs, mask) = abi::decode(frame)?;
    Some((regs, linux_sigset_to_kernel(mask)))
}

/// The registers and mask `rt_sigreturn` may resume with, or `None` for a
/// forged or unreadable frame.
pub fn restore_frame(user_rsp: u64) -> Option<(UserContext, u64)> {
    let (mut regs, mask) = parse_frame(user_rsp)?;
    sanitize_regs(&mut regs).then_some((regs, mask))
}

/// Restore the interrupted x87/SSE/AVX state from the frame `rt_sigreturn` was
/// entered with, into the calling task's live registers. A null `fpstate`
/// resets to the power-on state (as Linux does); a misaligned or unreadable
/// image is a forged frame (`None`). The image's extended part is used only
/// when its markers are consistent (`abi::read_fpstate`); MXCSR's reserved
/// bits and the `XSAVE` header are cleaned by [`crate::arch::fpu::load`].
pub fn restore_fpstate(user_rsp: u64) -> Option<()> {
    use crate::arch::fpu;
    let frame = user_rsp.checked_sub(abi::SIGRETURN_SP_OFFSET)?;
    let ptr = abi::fpstate_pointer(frame)?;
    let me = current();
    if ptr == 0 {
        fpu::reset_for(me);
        return Some(());
    }
    // The pointer is the user's: it must name user memory before any backend
    // reads it (the backend adds its own alignment and size rules).
    if ptr < MIN_FRAME_ADDR || !crate::mem::layout::is_user_range(ptr, fpu::MIN_IMAGE as u64) {
        return None;
    }
    let image = abi::read_fpstate(ptr)?;
    fpu::load(me, &image);
    Some(())
}

/// Terminate the current process as if it took an unhandled `SIGSEGV` and never
/// return: used when a frame cannot be built or restored.
pub fn die_with_segv() -> ! {
    terminate_current(128 + SIGSEGV as u64);
    halt_forever()
}
