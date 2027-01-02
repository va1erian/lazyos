//! Processor time (`task::cputime`): who ran for how long, the clocks and timers
//! that show it, and what a wait is told of a child's.
//!
//! The suite makes a task current by hand and lets real time pass, so what it
//! compares with is that time, measured just outside and just inside of the run.

use super::*;
use crate::arch::time::{self, monotonic_ns};
use crate::process::linux;
use crate::task::cputime::{self, Spent, Whose};
use crate::task::signal;

mod clocks;
mod counting;
mod soak;
mod timers;

pub(super) const CASES: &[(&str, Test)] = &[
    ("cputime_counts_runs_only", counting::runs_only),
    ("cputime_splits_off_the_kernel", counting::kernel_part),
    ("cputime_halted_is_nobodys", counting::halted),
    ("cputime_threads_leave_it_behind", counting::threads),
    ("cputime_children_when_waited_for", counting::children),
    ("cputime_clock_ids", clocks::ids),
    ("cputime_clock_of_others", clocks::of_others),
    ("cputime_over_messenger", clocks::service),
    ("cputime_timers_on_it", timers::on_it),
    ("cputime_timers_of_a_thread", timers::of_a_thread),
    ("cputime_timers_follow_the_wall", timers::follow_the_wall),
    ("cputime_timers_faster_than_looked_at", timers::too_fast),
    ("cputime_timers_between_looks", timers::between_looks),
    ("cputime_timers_sigcont", timers::sigcont),
    ("cputime_soak_switches", soak::switches),
    ("cputime_soak_generations", soak::generations),
    ("cputime_soak_timers", soak::timers),
];

const MS: u64 = 1_000_000;

const EFAULT: u64 = (-14i64) as u64;
const EINVAL: u64 = (-22i64) as u64;

/// A Linux call with its arguments in kernel memory.
fn sys(nr: u64, args: [u64; 4]) -> u64 {
    linux::dispatch_args_for_test(nr, args[0], args[1], args[2], args[3])
}

fn fresh() {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    signal::harness::reset();
    task::itimer::reset_for_test();
}

/// A child of the current process, with every signal blocked.
fn fork() -> Result<usize, String> {
    let slot = task::spawn_fork().map_err(|error| format!("fork: {error}"))?;
    task::harness::set_kind(slot, task::Kind::Linux);
    signal::set_blocked(slot, u64::MAX);
    Ok(slot)
}

/// A thread of the process of `slot`.
fn thread_of(slot: usize) -> Result<usize, String> {
    let before = task::current();
    task::harness::switch_current(slot);
    let thread = task::spawn_thread("cputime", crate::process::USER_STACK_TOP, 0, 0);
    task::harness::switch_current(before);
    let thread = thread.map_err(|error| format!("thread: {error}"))?;
    signal::set_blocked(thread, u64::MAX);
    Ok(thread)
}

/// A clock that goes on: with the interrupts off, as they are here, the monotonic
/// one stands still after a tick.
fn clock_ns() -> u64 {
    time::cycles_to_ns(time::cycles()).unwrap_or(0)
}

/// Let `ns` pass; what passed.
fn spin(ns: u64) -> u64 {
    let start = clock_ns();
    loop {
        let passed = clock_ns() - start;
        if passed >= ns {
            return passed;
        }
        core::hint::spin_loop();
    }
}

/// `slot` runs for `ns` and whoever ran before goes on: the least and the most
/// time it can have had.
fn run(slot: usize, ns: u64) -> (u64, u64) {
    let before = task::current();
    let start = clock_ns();
    task::harness::switch_current(slot);
    let least = spin(ns);
    task::harness::switch_current(before);
    (least, clock_ns() - start)
}

/// Whether `ns` is between the two, give or take what the conversion loses.
fn within(ns: u64, (least, most): (u64, u64)) -> bool {
    const ROUNDING: u64 = 1_000;
    (least.saturating_sub(ROUNDING)..=most + ROUNDING).contains(&ns)
}

fn of(whose: Whose) -> Result<Spent, String> {
    cputime::spent(whose).ok_or_else(|| format!("{whose:?} has no time"))
}

/// End `slots` and collect them, as children of the kernel task.
fn end(slots: &[usize]) -> Result<(), String> {
    task::harness::switch_current(task::KERNEL_TASK);
    for &slot in slots {
        task::harness::finish(slot, 0);
    }
    while task::reap_child().is_some() {}
    for &slot in slots {
        task::harness::simulate_tick();
        task::reclaim_pending();
        check!(task::harness::state(slot).is_none(), "{slot} is left over");
    }
    check!(task::itimer::in_use() == 0, "timers are left over");
    Ok(())
}
