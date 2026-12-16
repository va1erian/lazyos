//! Delivering synchronous CPU faults (`#PF`, `#GP`, `#UD`, `#DE`) to a
//! userspace handler through the same frame path as any other signal
//! (issues #7, #246).
//!
//! Only a handler is delivered here. Everything else (default, ignore, a
//! blocked signal, a frame that does not fit) returns false and the caller
//! ends the process, as Linux does for a fault it cannot deliver.

use super::{
    arm_handler, bit, current_info, prepare_handler, with_both, Disposition, Kind, SigInfo,
    FPE_INTDIV, ILL_ILLOPC, SA_SIGINFO, SEGV_ACCERR, SEGV_MAPERR, SIGFPE, SIGILL, SIGSEGV,
    SI_KERNEL, TASKS,
};
use crate::arch::trap::TrapFrame;
use crate::mem::aspace::Fault;

/// The exceptions [`deliver_exception`] can turn into a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exception {
    /// `#DE`: `SIGFPE`, `FPE_INTDIV`.
    DivideError,
    /// `#UD`: `SIGILL`, `ILL_ILLOPC`.
    InvalidOpcode,
    /// `#GP`: `SIGSEGV`, `SI_KERNEL`.
    GeneralProtection,
}

impl Exception {
    /// The signal Linux raises for this exception.
    pub const fn signal(self) -> u8 {
        match self {
            Exception::DivideError => SIGFPE,
            Exception::InvalidOpcode => SIGILL,
            Exception::GeneralProtection => SIGSEGV,
        }
    }

    /// `siginfo_t` for a fault at `rip`. `#GP` has no meaningful address.
    fn info(self, rip: u64) -> SigInfo {
        match self {
            Exception::DivideError => SigInfo::fault(FPE_INTDIV, rip),
            Exception::InvalidOpcode => SigInfo::fault(ILL_ILLOPC, rip),
            Exception::GeneralProtection => SigInfo::fault(SI_KERNEL, 0),
        }
    }
}

/// The `si_code` Linux gives a `SIGSEGV` page fault: `SEGV_ACCERR` when the
/// address is mapped but the access is not allowed, `SEGV_MAPERR` when
/// nothing is mapped there.
///
/// A fault on a `present` page says its protection refused the access: a
/// store to a read-only page, or an instruction fetch from a no-execute
/// page, which is how a W^X flip shows up. A not-present fault inside a VMA
/// (a `PROT_NONE` range, a store to a read-only demand-zero range) is also an
/// access error; only an address no VMA covers is a map error. Whether the
/// access was a store says nothing about which: a store to an unmapped page
/// is `SEGV_MAPERR`.
pub fn segv_code(present: bool, in_vma: bool) -> i32 {
    if present || in_vma {
        SEGV_ACCERR
    } else {
        SEGV_MAPERR
    }
}

/// Deliver `SIGSEGV` for a page fault that COW/demand-zero could not resolve,
/// as the backend decoded it. Returns true when a handler was entered: the
/// caller resumes the faulting task at the handler instead of ending it.
pub fn deliver_fault(frame: TrapFrame, fault: Fault) -> bool {
    let in_vma = current_info()
        .is_some_and(|(_, aspace)| crate::mem::vma::find(aspace, fault.addr).is_some());
    deliver(
        frame,
        SIGSEGV,
        SigInfo::fault(segv_code(fault.present, in_vma), fault.addr),
    )
}

/// Deliver the signal for `exception` raised by ring-3 code whose saved frame
/// is `frame`. Returns true when a handler was entered.
pub fn deliver_exception(frame: TrapFrame, exception: Exception) -> bool {
    deliver(frame, exception.signal(), exception.info(frame.pc()))
}

/// Enter the handler for `sig` from the fault `frame` (the gate's, rewritten
/// in place to resume in the handler).
fn deliver(frame: TrapFrame, sig: u8, info: SigInfo) -> bool {
    let Some((slot, aspace)) = current_info() else {
        return false;
    };
    // A synchronous fault cannot wait for an unblock: the instruction would
    // just fault again. Linux force-kills instead, and so do we.
    // The fault belongs to this thread: its mask decides, and the signal
    // waits in (and is taken from) its own pending set.
    let deliverable = with_both(aspace, slot, |state, thread| {
        let deliverable = matches!(state.actions[sig as usize], Disposition::Handler { .. })
            && thread.blocked & bit(sig) == 0;
        if deliverable {
            thread.pending |= bit(sig);
            thread.infos[sig as usize] = info;
        }
        deliverable
    });
    if !deliverable {
        return false;
    }
    let Some(armed) = arm_handler(aspace, slot, sig) else {
        return false;
    };
    let native = {
        let tasks = TASKS.lock();
        tasks[slot]
            .as_ref()
            .is_some_and(|task| task.kind == Kind::Native || task.kstack_top == 0)
    };
    let mut regs = frame.user_context();
    // No frame means no handler entry: the caller ends the process.
    let Some(result) = prepare_handler(&regs, sig, &armed, native, slot) else {
        return false;
    };
    crate::task::trace::record_signal(
        slot,
        sig,
        crate::task::trace::Via::Fault { addr: info.addr },
        regs.pc(),
        regs.sp(),
    );
    let rest = (!native && armed.flags & SA_SIGINFO != 0).then_some((result.info, result.ucontext));
    regs.enter_handler(result.pc, result.sp, result.ret, sig as u64, rest);
    frame.set_user_context(&regs);
    true
}
