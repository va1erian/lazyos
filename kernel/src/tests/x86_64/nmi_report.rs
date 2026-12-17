//! The NMI hang report (`arch::nmi::report`): the x86 handler's view of the
//! CPU it stopped (the interrupted `rip`, `cs`, `rflags` and `rsp` the CPU
//! pushed). Moved from `preempt_lock_suite` in A7, which still runs these
//! cases in its table, same names and order; `kernel_task_only` is that
//! suite's.

use crate::arch::nmi::{self, Interrupted};
use crate::tests::preempt_lock_suite::kernel_task_only;
use crate::tests::*;

/// A `fmt::Write` sink into a heap string (tests only; the real report
/// writes to the UART).
struct Capture(String);

impl core::fmt::Write for Capture {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.0.push_str(s);
        Ok(())
    }
}

/// A report over a ring-0 context on this stack: every section present, the
/// lock line parseable, the kernel task listed, stack words dumped.
pub(in crate::tests) fn nmi_report_is_complete() -> Result<(), String> {
    kernel_task_only();
    let probe = 0u64;
    let at = Interrupted {
        rip: nmi_report_is_complete as *const () as u64,
        cs: 0x8,
        rflags: 0x2,
        rsp: core::ptr::addr_of!(probe) as u64 & !7,
    };
    let mut out = Capture(String::new());
    check!(nmi::report(&mut out, &at).is_ok(), "report failed");
    let text = out.0;
    for needle in [
        "HANG:BEGIN reason=nmi",
        "HANG:CPU rip=",
        " if=0 ",
        "HANG:LOCKS tasks=free heap=free console=free serial=free signals=free vfs=free",
        "HANG:LASTTICK",
        "HANG:TASK slot=0 name=",
        "HANG:END",
    ] {
        check!(text.contains(needle), "report lacks {needle:?}:\n{text}");
    }
    let stack_lines = text.lines().filter(|l| l.starts_with("HANG:STACK")).count();
    check!(stack_lines >= 1, "no stack words dumped:\n{text}");
    Ok(())
}

/// Soak: many reports in a row leave the heap exactly as it was (the NMI
/// path must never allocate) and never leave a lock held.
pub(in crate::tests) fn soak_nmi_report_is_allocation_free() -> Result<(), String> {
    kernel_task_only();
    let at = Interrupted {
        rip: 0,
        cs: 0x2b,
        rflags: 0x202,
        rsp: 0,
    };
    // A fixed sink, so the only possible heap traffic is the report's own.
    struct Sink(usize);
    impl core::fmt::Write for Sink {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            self.0 += s.len();
            Ok(())
        }
    }
    let mut sink = Sink(0);
    let _ = crate::mem::heap_harness::take();
    for _ in 0..2_000 {
        check!(nmi::report(&mut sink, &at).is_ok(), "report failed");
    }
    let (sections, _) = crate::mem::heap_harness::take();
    check!(sections == 0, "2000 reports took {sections} heap sections");
    check!(sink.0 > 2_000 * 64, "reports were empty ({} bytes)", sink.0);
    check!(
        !crate::mem::heap_locked() && !task::diag::table_locked(),
        "a report left a lock held"
    );
    Ok(())
}
