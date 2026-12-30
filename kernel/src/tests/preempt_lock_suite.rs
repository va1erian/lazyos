//! Locks shared with non-preemptible code must never be held preemptibly
//! (issue #382), and the NMI hang report that diagnosed it (its cases are
//! the x86 handler's, in `tests/x86_64/nmi_report.rs`, run from this table).
//!
//! The desktop boot hung when a timer tick preempted the kernel mux in the
//! middle of a full-screen blit: the mux held the console lock with
//! interrupts on, the tick handed the CPU to `xuid`, and `xuid`'s `present`
//! syscall spun on that lock with interrupts off, forever. The heap has the
//! same shape (the mux allocates preemptibly, syscalls and the scheduler's
//! signal sweep with interrupts off). Both locks are now taken with
//! interrupts masked, so a tick can never find them held.
//!
//! With that fixed, the CI stress found the same shape in a syscall:
//! native `read_char` slept with `enable(); hlt()` and then polled the task
//! table with interrupts still on, so a tick landing in `take_key` spun in
//! the scheduler on the table lock. Syscall busy-waits now go through
//! `task::poll_until`, which masks interrupts again after every nap.

use super::*;
use crate::task::harness;

/// Real timer ticks the soak runs through (one second at 100 Hz).
pub(in crate::tests) const SOAK_TICKS: u64 = 100;
/// Iteration cap, so a dead PIT fails the soak instead of hanging it.
pub(in crate::tests) const SOAK_MAX_ROUNDS: u64 = 50_000_000;

/// A lone runnable kernel task, so a real tick's `schedule` has nowhere to
/// switch to and simply resumes the test.
pub(in crate::tests) fn kernel_task_only() {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    task::set_blocked(false);
}

/// Run `f` with interrupts on, every line masked and the tick running only
/// when `tick`, restoring every mask and `IF=0` afterwards.
pub(in crate::tests) fn with_irqs_on(
    tick: bool,
    f: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    super::lines::with_tick(tick, f)
}

/// The console lock is held with interrupts off even when the caller runs
/// with them on (the mux), and the caller's `IF` comes back.
pub fn console_lock_masks_interrupts() -> Result<(), String> {
    with_irqs_on(false, || {
        let inside = crate::console::with_framebuffer(|_| {
            (crate::arch::irq::enabled(), crate::console::locked())
        });
        check!(inside.is_some(), "no console framebuffer in the test boot");
        check!(
            inside == Some((false, true)),
            "inside with_framebuffer (IF, locked) = {inside:?}, expected (false, true)"
        );
        check!(
            !crate::console::locked(),
            "the console lock was not released"
        );
        check!(
            crate::arch::irq::enabled(),
            "with_framebuffer did not restore IF=1"
        );
        Ok(())
    })
}

/// Every heap critical section runs with interrupts off, from an `IF=1`
/// caller too, and hands `IF=1` back.
pub fn heap_lock_masks_interrupts() -> Result<(), String> {
    let _ = crate::mem::heap_harness::take();
    with_irqs_on(false, || {
        for size in 1..=512usize {
            let block = alloc::vec![0u8; size * 8];
            core::hint::black_box(&block);
        }
        check!(
            crate::arch::irq::enabled(),
            "allocation did not restore IF=1"
        );
        Ok(())
    })?;
    let (sections, unmasked) = crate::mem::heap_harness::take();
    check!(sections >= 1024, "only {sections} heap sections observed");
    check!(
        unmasked == 0,
        "{unmasked} of {sections} heap sections ran with interrupts on"
    );
    check!(!crate::mem::heap_locked(), "the heap lock is still held");
    Ok(())
}

/// One round of mux-shaped work: heap churn of varied sizes, and a small
/// blit through the console lock every eighth round.
fn mux_round(round: u64) {
    let block = alloc::vec![round as u8; 16 + (round as usize * 97) % 8192];
    core::hint::black_box(&block);
    drop(block);
    if round % 8 == 0 {
        let pixels = [0x40u8; 32 * 32 * 4];
        crate::console::with_framebuffer(|fb| {
            fb.blit_rgba_region(&pixels, 32, 32, 0, 0, 0, 0, 32, 32)
        });
    }
}

/// Soak with the real PIT: a second of ticks lands on a kernel context that
/// does nothing but heap and console work with `IF=1`, as the mux does. No
/// tick may find either lock held: every such tick is a preempted holder,
/// the precondition of the #382 hang. Fails on the unmasked locks within a
/// handful of ticks.
pub fn soak_ticks_never_preempt_lock_holders() -> Result<(), String> {
    kernel_task_only();
    let _ = harness::take_tick_lock_stats();
    let start = task::ticks();
    let mut rounds = 0u64;
    with_irqs_on(true, || {
        while task::ticks() < start + SOAK_TICKS && rounds < SOAK_MAX_ROUNDS {
            mux_round(rounds);
            rounds += 1;
        }
        Ok(())
    })?;
    let (in_kernel, preempted) = harness::take_tick_lock_stats();
    let elapsed = task::ticks() - start;
    check!(
        elapsed >= SOAK_TICKS,
        "only {elapsed} ticks in {rounds} rounds: the PIT did not run"
    );
    check!(
        in_kernel >= SOAK_TICKS / 2,
        "only {in_kernel} of {elapsed} ticks interrupted the workload"
    );
    check!(
        preempted == 0,
        "{preempted} of {in_kernel} ticks preempted a heap/console lock holder ({rounds} rounds)"
    );
    Ok(())
}

/// The kernel task's work that reaches the task table: a dead driver's claims
/// released by the mux's bottom half, and the shutdown watchdog's kill.
/// Slot 5 is empty here, so the release only looks it up.
fn mux_table_work() {
    crate::dev::note_task_exited(5);
    crate::dev::intx::service();
    crate::process::power::watchdog::kill_userspace();
}

/// The kernel task's own calls into the task table mask interrupts, though
/// the mux makes them with `IF=1`, and hand `IF=1` back. The first pass
/// proves the check sees a table locked with interrupts on.
pub fn mux_table_work_masks_interrupts() -> Result<(), String> {
    kernel_task_only();
    let _ = harness::take_unmasked_table_lock();
    with_irqs_on(false, || {
        harness::with_table_locked(|| ());
        check!(
            harness::take_unmasked_table_lock().is_some(),
            "a table locked with interrupts on went unnoticed"
        );
        mux_table_work();
        check!(crate::arch::irq::enabled(), "the caller's IF=1 was lost");
        match harness::take_unmasked_table_lock() {
            Some(at) => Err(format!("{at} locked the task table with interrupts on")),
            None => Ok(()),
        }
    })
}

/// Arm the deadline timer `ns` from now, whatever the caller's `IF`; returns
/// the deadline.
fn arm_deadline_in(ns: u64) -> u64 {
    let now = crate::arch::time::monotonic_ns();
    crate::arch::irq::without(|| crate::arch::timer::program_deadline(Some(now + ns), now));
    now + ns
}

/// Soak: a second of ticks, and a deadline interrupt every 50 us or so, land
/// on the kernel task's table work. None may find the table held.
pub fn soak_timers_never_find_table_held() -> Result<(), String> {
    kernel_task_only();
    let _ = harness::take_table_holder_interrupts();
    let _ = harness::take_unmasked_table_lock();
    let start = task::ticks();
    let (mut rounds, mut deadline) = (0u64, 0u64);
    with_irqs_on(true, || {
        while task::ticks() < start + SOAK_TICKS && rounds < SOAK_MAX_ROUNDS {
            // Only once the last one passed: arming again sooner would put it
            // off for ever.
            if crate::arch::time::monotonic_ns() > deadline {
                deadline = arm_deadline_in(50_000);
            }
            mux_table_work();
            rounds += 1;
        }
        Ok(())
    })?;
    let held = harness::take_table_holder_interrupts();
    let elapsed = task::ticks() - start;
    check!(
        elapsed >= SOAK_TICKS,
        "only {elapsed} ticks in {rounds} rounds: the timer did not run"
    );
    check!(
        held == 0,
        "{held} timer interrupts found the task table held ({rounds} rounds)"
    );
    if let Some(at) = harness::take_unmasked_table_lock() {
        return Err(format!("{at} locked the task table with interrupts on"));
    }
    Ok(())
}

/// A deadline interrupt that stops a holder of the task table is reported,
/// as a tick is, instead of spinning on the table forever: here the table is
/// held with interrupts on, against the rule, while deadlines pass. More
/// interrupts than ticks proves the deadline timer's own were seen.
#[cfg(target_arch = "x86_64")]
pub fn deadline_reports_table_holder() -> Result<(), String> {
    use crate::arch::time::monotonic_ns;
    if !crate::arch::timer::deadline_available() {
        crate::trace::test!("preempt_deadline_reports_table_holder:INFO:no deadline timer");
        return Ok(());
    }
    kernel_task_only();
    let _ = harness::take_table_holder_interrupts();
    let (start, until) = (task::ticks(), monotonic_ns() + 2_000_000_000);
    // Ticks are read before the interrupts found, so one that lands between
    // the two reads only helps.
    let (mut found, mut ticks) = (0, 0);
    with_irqs_on(true, || {
        harness::with_table_locked(|| {
            while found < ticks + 10 && monotonic_ns() < until {
                arm_deadline_in(200_000);
                let next = monotonic_ns() + 1_000_000;
                while monotonic_ns() < next {
                    core::hint::spin_loop();
                }
                ticks = task::ticks() - start;
                found += harness::take_table_holder_interrupts();
            }
        });
        Ok(())
    })?;
    let _ = harness::take_unmasked_table_lock();
    check!(
        found >= ticks + 10,
        "{found} timer interrupts found the held table over {ticks} ticks"
    );
    Ok(())
}

/// Run `f` with the PIT line unmasked but `IF` left as the caller has it
/// (off, like a syscall), restoring the mask afterwards.
fn with_timer_unmasked<R>(f: impl FnOnce() -> R) -> R {
    let saved = crate::arch::timer::tick_held();
    crate::arch::timer::set_tick_held(false);
    let result = f();
    crate::arch::timer::set_tick_held(saved);
    result
}

/// Poll like native `read_char` does, with the PIT running: `take_key` (the
/// task table) until `ticks` ticks have passed. Returns `(attempts,
/// attempts that ran with interrupts on)`.
fn poll_like_read_char(ticks: u64) -> (u64, u64) {
    let start = task::ticks();
    let (mut attempts, mut unmasked) = (0u64, 0u64);
    task::poll_until(|| {
        attempts += 1;
        if crate::arch::irq::enabled() {
            unmasked += 1;
        }
        let _ = task::take_key();
        (task::ticks() >= start + ticks).then_some(())
    });
    (attempts, unmasked)
}

/// The syscall busy-wait helper masks interrupts for every attempt and
/// returns with them masked, as the syscall entry left them. The old
/// `enable(); hlt()` loop ran every attempt after the first with `IF=1`, and
/// `logind`'s `read_char` hung a boot when a tick landed on its `take_key`.
pub fn poll_until_masks_every_attempt() -> Result<(), String> {
    kernel_task_only();
    let ((attempts, unmasked), if_after) = with_timer_unmasked(|| {
        let polled = poll_like_read_char(5);
        (polled, crate::arch::irq::enabled())
    });
    check!(
        attempts >= 2,
        "only {attempts} attempts: the helper never napped"
    );
    check!(
        unmasked == 0,
        "{unmasked} of {attempts} attempts ran with interrupts on"
    );
    check!(!if_after, "poll_until returned with interrupts on");
    Ok(())
}

/// Soak: a few seconds of `read_char`-style polling under real ticks, every
/// attempt masked, and the ticks keep coming (a tick that preempted a
/// `take_key` would deadlock the scheduler instead).
pub fn soak_poll_until_under_ticks() -> Result<(), String> {
    kernel_task_only();
    let total = with_timer_unmasked(|| {
        (0..30).fold((0u64, 0u64), |total, _| {
            let (attempts, unmasked) = poll_like_read_char(10);
            (total.0 + attempts, total.1 + unmasked)
        })
    });
    check!(total.0 >= 150, "only {} attempts in 300 ticks", total.0);
    check!(
        total.1 == 0,
        "{} of {} attempts ran with interrupts on",
        total.1,
        total.0
    );
    Ok(())
}

pub(super) const CASES: &[(&str, Test)] = &[
    (
        "preempt_console_lock_masks_interrupts",
        console_lock_masks_interrupts,
    ),
    (
        "preempt_heap_lock_masks_interrupts",
        heap_lock_masks_interrupts,
    ),
    (
        "preempt_soak_ticks_never_preempt_lock_holders",
        soak_ticks_never_preempt_lock_holders,
    ),
    (
        "preempt_mux_table_work_masks_interrupts",
        mux_table_work_masks_interrupts,
    ),
    (
        "preempt_soak_timers_never_find_table_held",
        soak_timers_never_find_table_held,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "preempt_deadline_reports_table_holder",
        deadline_reports_table_holder,
    ),
    (
        "preempt_poll_until_masks_every_attempt",
        poll_until_masks_every_attempt,
    ),
    (
        "preempt_soak_poll_until_under_ticks",
        soak_poll_until_under_ticks,
    ),
    // The x86 NMI handler's report (`tests::x86::nmi_report`), run here
    // in the suite's order.
    #[cfg(target_arch = "x86_64")]
    (
        "preempt_nmi_report_is_complete",
        x86::nmi_report::nmi_report_is_complete,
    ),
    #[cfg(target_arch = "x86_64")]
    (
        "preempt_soak_nmi_report_is_allocation_free",
        x86::nmi_report::soak_nmi_report_is_allocation_free,
    ),
];
