//! Synthetic exception frames in the layouts the x86-64 gates save, for the
//! fault suite's delivery cases (`tests::x86::fault_suite`).

use crate::arch::fault::Fault;
use crate::arch::trap::TrapFrame;
use alloc::string::String;
use alloc::vec::Vec;

/// A synthetic saved-register frame for `exception` on a fresh user stack:
/// 15 registers, an error code when the class has one, then RIP, CS, RFLAGS,
/// RSP and SS. Returns the frame and the stack that must outlive it.
pub(in crate::tests) fn exception_frame(
    exception: Fault,
) -> Result<(Vec<u64>, crate::tests::UserStack), String> {
    let stack = crate::tests::UserStack::new()?;
    let top = stack.top();
    let rip = rip_index(exception);
    let mut frame = alloc::vec![0u64; rip + 5];
    frame[9] = 0xd1d1; // rdi
    frame[rip] = 0x0040_1234;
    frame[rip + 1] = 0x23;
    frame[rip + 2] = 0x202;
    frame[rip + 3] = top - 0x100;
    frame[rip + 4] = 0x1b;
    Ok((frame, stack))
}

/// Frame word of the saved RIP for `exception`: `#GP` pushes an error code.
pub(in crate::tests) fn rip_index(exception: Fault) -> usize {
    match exception {
        Fault::GeneralProtection => 16,
        _ => 15,
    }
}

/// `frame` (a synthetic frame [`exception_frame`] built) as the gate hands it.
pub(in crate::tests) fn trap_frame(exception: Fault, frame: &mut [u64]) -> TrapFrame {
    let base = frame.as_mut_ptr() as u64;
    // SAFETY: `frame` is a whole synthetic frame in the layout `exception`'s
    // gate saves, owned by the caller for the duration.
    unsafe {
        match exception {
            Fault::GeneralProtection => TrapFrame::with_error(base),
            _ => TrapFrame::saved(base),
        }
    }
}

/// A synthetic page-fault frame (the `#GP` layout: an error code, here the
/// one the CPU pushes for `fault`, before RIP) on a fresh user stack. The
/// stack must outlive the frame.
pub(in crate::tests) fn page_fault_frame(
    fault: crate::mem::aspace::Fault,
) -> Result<(Vec<u64>, crate::tests::UserStack), String> {
    let (mut frame, stack) = exception_frame(Fault::GeneralProtection)?;
    frame[rip_index(Fault::GeneralProtection) - 1] = crate::arch::aspace::entry::code(fault);
    Ok((frame, stack))
}

/// The page-fault frame from [`page_fault_frame`] as the gate hands it.
pub(in crate::tests) fn page_fault_trap(frame: &mut [u64]) -> TrapFrame {
    trap_frame(Fault::GeneralProtection, frame)
}
