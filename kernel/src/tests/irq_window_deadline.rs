//! The APIC deadline timer inside an interrupt window (`arch::event_timer`,
//! `arch::irq_window`): a regression test of the deadlock it caused, beside
//! the window suite whose helpers it uses.

use super::irq_window_suite::{calibrated, in_syscall, kernel_task_only, spin_us, NR_A};
use super::*;
use crate::arch::{clock, irq_window};

/// The APIC deadline timer firing inside a window takes no lock: with the
/// task table held (as the exit path holds it while it prints, and the
/// serial drain opens windows), a deadline that comes due is acknowledged and
/// left to the next ordinary tick. Its expiry, which takes the table, used to
/// run there and spin forever with interrupts off. A waiter whose deadline
/// passed meanwhile is still blocked when the window ends (nothing expired
/// it there), and the expiry the next tick runs (`task::expire_due`, here
/// called directly: a real tick would switch to the woken task) times it
/// out. That a tick reaches that expiry is the deadline suite's.
pub fn deadline_timer_defers_in_window() -> Result<(), String> {
    calibrated()?;
    if !crate::arch::event_timer::available() {
        return Ok(()); // No deadline timer on this machine: nothing to defer.
    }
    kernel_task_only();
    for _ in 0..20 {
        let (taken, _) = in_syscall(NR_A, || {
            task::harness::with_table_locked(|| {
                let now = clock::monotonic_ns();
                crate::arch::event_timer::program(Some(now + 2_000_000), now);
                let before = task::ticks();
                spin_us(25_000, irq_window::poll_point);
                task::ticks() - before
            })
        });
        check!(taken >= 2, "only {taken} ticks taken with a deadline armed");
    }
    check!(
        !crate::task::diag::table_locked(),
        "the task table stayed locked"
    );
    // Deferred, not lost: a waiter whose deadline passed inside the window
    // is still blocked afterwards, then timed out by the ordinary expiry.
    let waiter = task::spawn_fork().map_err(|e| format!("spawn: {e}"))?;
    let queue = crate::task::wait::WaitQueue::new(crate::task::WaitKind::Sleep);
    let deadline = clock::monotonic_ns() + 2_000_000;
    queue.park_ns(waiter, Some(deadline));
    let ((), _) = in_syscall(NR_A, || {
        task::harness::with_table_locked(|| {
            crate::arch::event_timer::program(Some(deadline), clock::monotonic_ns());
            spin_us(25_000, irq_window::poll_point);
        })
    });
    check!(
        matches!(
            task::harness::state(waiter),
            Some(crate::task::TaskState::Blocked { .. })
        ),
        "the deadline expired inside the window: {:?}",
        task::harness::state(waiter)
    );
    task::expire_due();
    let reason = task::harness::take_wake_reason(waiter);
    check!(
        reason == Some(crate::task::WakeReason::TimedOut),
        "the deferred deadline was lost: {reason:?}"
    );
    queue.notify_all();
    task::harness::reset();
    Ok(())
}

/// Park a fresh waiter on `queue` until `deadline` (monotonic ns).
fn parked_waiter(queue: &crate::task::wait::WaitQueue, deadline: u64) -> Result<usize, String> {
    let waiter = task::spawn_fork().map_err(|e| format!("spawn: {e}"))?;
    queue.park_ns(waiter, Some(deadline));
    Ok(waiter)
}

fn blocked(slot: usize) -> bool {
    matches!(
        task::harness::state(slot),
        Some(crate::task::TaskState::Blocked { .. })
    )
}

/// One syscall whose windows let a waiter's deadline pass (it spans a tick:
/// between ticks the clock stops at the period's end): the
/// windows leave it blocked, and the syscall's return (`task::irqwork`,
/// which the gate runs after the body) times it out, not the next tick.
fn deadline_expires_at_exit() -> Result<(), String> {
    let queue = crate::task::wait::WaitQueue::new(crate::task::WaitKind::Sleep);
    let waiter = parked_waiter(&queue, clock::monotonic_ns() + 1_000_000)?;
    let ((), latency) = in_syscall(NR_A, || spin_us(15_000, irq_window::poll_point));
    let early = blocked(waiter);
    // `in_syscall` consumed the mark the windows left: put it back for the
    // return to find, as the gate would.
    if latency.deferred {
        irq_window::note_deferred();
    }
    crate::task::irqwork::at_syscall_exit();
    let reason = task::harness::take_wake_reason(waiter);
    queue.notify_all();
    task::harness::reset();
    check!(latency.opened >= 1, "no window opened ({latency:?})");
    check!(latency.deferred, "the windows did not mark the CPU");
    check!(early, "the deadline expired inside the window");
    check!(
        reason == Some(crate::task::WakeReason::TimedOut),
        "the syscall's return did not expire the deadline: {reason:?}"
    );
    Ok(())
}

/// A syscall that opened a window runs the deferred expiry on its return;
/// one that latched nothing pays one load and expires nothing (its waiter
/// is left to the ordinary expiry).
pub fn exit_runs_deferred_work() -> Result<(), String> {
    calibrated()?;
    kernel_task_only();
    let _ = irq_window::take_deferred();
    deadline_expires_at_exit()?;
    check!(!irq_window::take_deferred(), "the return left its mark set");
    // Nothing latched: the fast path skips the expiry.
    let queue = crate::task::wait::WaitQueue::new(crate::task::WaitKind::Sleep);
    // Due at once (the clock never goes back), with no window to latch it.
    let waiter = parked_waiter(&queue, clock::monotonic_ns())?;
    crate::task::irqwork::at_syscall_exit();
    let skipped = blocked(waiter);
    task::expire_due();
    let reason = task::harness::take_wake_reason(waiter);
    queue.notify_all();
    task::harness::reset();
    check!(skipped, "a return with nothing latched ran the expiry");
    check!(
        reason == Some(crate::task::WakeReason::TimedOut),
        "the ordinary expiry lost the deadline: {reason:?}"
    );
    Ok(())
}

/// i8042 bytes collected with interrupts off (a poll point's `service`)
/// are decoded by the syscall's return, not left for the next tick.
pub fn exit_decodes_collected_bytes() -> Result<(), String> {
    use crate::input::ps2::{self, Byte, Port};
    ps2::reset();
    let _ = irq_window::take_deferred();
    ps2::with_fifo(|fifo| {
        // 'A' pressed and released.
        for value in [0x1E, 0x9E] {
            fifo.push(Byte {
                port: Port::Keyboard,
                value,
            });
        }
    });
    ps2::mark_pending();
    irq_window::note_deferred();
    crate::task::irqwork::at_syscall_exit();
    let left = ps2::with_fifo(|fifo| fifo.pop().is_some());
    ps2::reset();
    crate::input::keyboard::reset();
    check!(!left, "the collected bytes were not decoded at the return");
    Ok(())
}

/// Soak: many short syscalls in a row, each letting a deadline pass inside
/// its windows; every one is expired by its own return.
pub fn soak_exit_runs_deferred_work() -> Result<(), String> {
    calibrated()?;
    kernel_task_only();
    for round in 0..60 {
        deadline_expires_at_exit().map_err(|e| format!("round {round}: {e}"))?;
    }
    Ok(())
}
