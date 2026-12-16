//! Containing CPU exceptions raised by ring-3 code (issue #7).
//!
//! A user program that dereferences a bad pointer, executes a privileged
//! instruction, divides by zero or hits any other exception must cost the
//! machine only that program. The exception handlers in `arch::idt` call
//! [`contain`] with the interrupted code segment: a ring-0 fault is a kernel
//! bug and still halts with a diagnostic, but a ring-3 fault ends the faulting
//! process (every thread sharing its address space, like a fatal signal) with
//! the conventional `128 + signal` status. The parent sees `SIGCHLD` and can
//! `wait` for the status, so the shell or supervisor carries on.

use super::trap::TrapFrame;
use crate::task::{current, signal};

/// The exception classes a user program can raise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    DivideError,
    InvalidOpcode,
    DeviceNotAvailable,
    /// #GP: privileged instruction, bad segment, non-canonical address.
    GeneralProtection,
    StackSegment,
    SegmentNotPresent,
    InvalidTss,
    /// x87 or SIMD floating point exception.
    FloatingPoint,
    AlignmentCheck,
    /// #PF that COW, demand paging and a `SIGSEGV` handler did not resolve.
    BadAccess,
}

impl Fault {
    /// The signal Linux raises for this exception, which fixes the exit
    /// status (`128 + signal`) the parent observes.
    pub const fn signal(self) -> u8 {
        match self {
            Fault::DivideError | Fault::FloatingPoint => signal::SIGFPE,
            Fault::InvalidOpcode | Fault::DeviceNotAvailable => signal::SIGILL,
            Fault::AlignmentCheck => signal::SIGBUS,
            Fault::GeneralProtection
            | Fault::StackSegment
            | Fault::SegmentNotPresent
            | Fault::InvalidTss
            | Fault::BadAccess => signal::SIGSEGV,
        }
    }

    /// The signal, `si_code` and `si_addr` a handler gets for this
    /// exception at `pc`, for the ones a ring-3 handler may catch (`#DE`,
    /// `#UD`, `#GP`; a page fault goes through `signal::deliver_fault`).
    /// `#GP` has no meaningful address.
    pub const fn delivery(self, pc: u64) -> Option<(u8, i32, u64)> {
        match self {
            Fault::DivideError => Some((signal::SIGFPE, signal::FPE_INTDIV, pc)),
            Fault::InvalidOpcode => Some((signal::SIGILL, signal::ILL_ILLOPC, pc)),
            Fault::GeneralProtection => Some((signal::SIGSEGV, signal::SI_KERNEL, 0)),
            _ => None,
        }
    }

    /// Short name for the serial diagnostic.
    pub const fn name(self) -> &'static str {
        match self {
            Fault::DivideError => "divide error",
            Fault::InvalidOpcode => "invalid opcode",
            Fault::DeviceNotAvailable => "device not available",
            Fault::GeneralProtection => "general protection fault",
            Fault::StackSegment => "stack segment fault",
            Fault::SegmentNotPresent => "segment not present",
            Fault::InvalidTss => "invalid TSS",
            Fault::FloatingPoint => "floating point exception",
            Fault::AlignmentCheck => "alignment check",
            Fault::BadAccess => "page fault",
        }
    }
}

/// Whether a code-segment selector saved by an exception belongs to ring 3.
/// The RPL is the CPL at the time of the fault, so this is the CPU's own
/// statement of who faulted, not something the program can spoof.
pub const fn from_user(code_segment: u64) -> bool {
    code_segment & 3 == 3
}

/// The exit status recorded for a process killed by `fault`.
pub const fn exit_status(fault: Fault) -> u64 {
    128 + fault.signal() as u64
}

/// End the process that owns the current task, as a fatal `fault` (only the
/// task itself when another thread's `execve` is ending it). Returns
/// the number of tasks terminated (0 for the kernel task, which is never
/// killed this way).
pub fn kill_current(fault: Fault) -> usize {
    signal::terminate_current(exit_status(fault))
}

/// Handle an exception with saved code segment `code_segment`. Returns only
/// when the fault came from ring 0 (the caller then halts as before). A ring-3
/// fault never returns: the process is terminated and this task waits for the
/// scheduler to switch away, exactly as the `exit` syscall does.
///
/// This is the entry for the `x86-interrupt` handlers, which have no saved
/// general registers; the naked exception stubs use [`contain_frame`] so the
/// report carries the full context.
pub fn contain(code_segment: u64, fault: Fault, detail: core::fmt::Arguments) {
    if !from_user(code_segment) {
        return;
    }
    end_process(fault, detail, None);
}

/// [`contain`] for an exception whose stub saved the general registers in
/// `frame`: the report then includes the registers and the user stack
/// (issue #375).
pub fn contain_frame(frame: TrapFrame, fault: Fault, detail: core::fmt::Arguments) {
    if !frame.user_mode() {
        return;
    }
    end_process(fault, detail, Some(&frame.user_context()));
}

/// Print the fatal-fault report, end the process and wait for the scheduler.
fn end_process(
    fault: Fault,
    detail: core::fmt::Arguments,
    regs: Option<&super::trap::UserContext>,
) -> ! {
    let slot = current();
    crate::serial_println!(
        "user: task {} killed by {} ({}), status {}",
        slot,
        fault.name(),
        detail,
        exit_status(fault)
    );
    crate::arch::fault_report::print(slot, regs);
    kill_current(fault);
    // Hand the CPU on now rather than at the next tick (P1.5).
    crate::task::exit_cpu()
}
