//! What the WebAssembly program cases share: the suite's task as the
//! programs' parent, the reap that tolerates the reclaimer, and the
//! statuses a program the kernel ended leaves.

use alloc::format;
use alloc::string::String;

use crate::task;

/// How a killed program ends: `128 + SIGKILL`.
pub const KILLED: u64 = 128 + 9;
/// How a trapped program ends: `128 + SIGILL`.
pub const TRAPPED: u64 = 128 + 4;

/// Make the suite's task the programs' parent.
pub fn parent() {
    task::register_kernel();
    task::harness::switch_current(task::KERNEL_TASK);
}

/// Sleep a tick at a time until `done` holds, at most `ticks` times.
pub fn wait_for(ticks: usize, mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..ticks {
        if done() {
            return true;
        }
        task::wait_sleep(task::ticks() + 1);
    }
    done()
}

/// Wait for `child` to end and reap it: its status, or `None` when the
/// kernel reclaimed it first. The suite's programs are children of slot 0,
/// which the reclaimer takes for "no parent": a program the scheduler's
/// sweep ended (as a killed program taken off the CPU in its code is) may
/// be reclaimed before the case reaps it. A real parent is never slot 0.
pub fn reap(child: usize) -> Result<Option<u64>, String> {
    let mut status = None;
    let mut gone = false;
    wait_for(4_000, || {
        status = task::reap_child_slot(child);
        gone = status.is_none() && task::harness::state(child).is_none();
        status.is_some() || gone
    });
    if status.is_none() && !gone {
        return Err(format!("program {child} never ended"));
    }
    Ok(status)
}

/// [`reap`] a program the reclaimer cannot take first (one that ended by
/// itself, in a call or from `_start`): its status.
pub fn reap_status(child: usize, what: &str) -> Result<u64, String> {
    let mut status = None;
    wait_for(4_000, || {
        status = task::reap_child_slot(child);
        status.is_some()
    });
    status.ok_or_else(|| format!("the {what} never ended"))
}

/// A program a case started, killed and reaped when dropped unless the
/// case let it go ([`Child::reaped`]): a check that returns early leaves
/// no program spinning behind it.
pub struct Child(Option<usize>);

impl Child {
    pub fn new(slot: usize) -> Child {
        Child(Some(slot))
    }

    /// The program's slot.
    pub fn slot(&self) -> usize {
        self.0.unwrap_or(usize::MAX)
    }

    /// The case reaped it (or will): nothing to clean up.
    pub fn reaped(mut self) -> usize {
        self.0.take().unwrap_or(usize::MAX)
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        let Some(slot) = self.0.take() else {
            return;
        };
        let _ = task::signal::send_to_slot(
            task::KERNEL_TASK,
            slot,
            task::signal::SIGKILL,
            task::signal::SigInfo::kernel(),
        );
        let _ = reap(slot);
    }
}

/// The deadline timer's overrun limit set to `periods` while it lives,
/// the default put back however the case returns.
pub struct OverrunLimit;

impl OverrunLimit {
    pub fn set(periods: u64) -> OverrunLimit {
        crate::arch::preempt_set_overrun_periods(periods);
        OverrunLimit
    }
}

impl Drop for OverrunLimit {
    fn drop(&mut self) {
        crate::arch::preempt_set_overrun_periods(crate::arch::PREEMPT_OVERRUN_PERIODS);
    }
}
