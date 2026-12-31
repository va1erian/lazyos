//! A signal sent while its thread is switched out *inside* the kernel, on its
//! way back to user mode.
//!
//! Every gate gives the CPU away as its last step (`task::preempt`), after
//! the pending signals were delivered. The saved frame is then the kernel's,
//! so neither the scheduler's sweep nor `deliver_on_resume` can enter a
//! handler, and the thread goes back to user mode with the signal still
//! pending. The next system call has to deliver it before anything else: one
//! that blocks the signal, or sleeps until the handler has run, otherwise
//! loses it for good. Twelve Open POSIX tests hung that way, about one run in
//! four.
//!
//! The programs (`tests::x86::signal_program`) wait in ring 3. The deadline
//! timer's interrupt wakes the suite in the middle of a tick, which leaves
//! the program switched out inside that interrupt's gate: the case above. The
//! signal is sent then, and the program makes its call.

use super::*;
use crate::tests::arch_contract::round_trip::{with_tasks, Runner};
use crate::tests::x86::signal_program;

/// The program page's words (see `signal_program`).
const RESULT: usize = 0xF00;
const HANDLED: usize = 0xF08;
const FINISHED: usize = 0xF10;
const STARTED: usize = 0xF20;

/// How long a program may take over one round before it counts as asleep for
/// good.
const PATIENCE_NS: u64 = 3_000_000_000;

fn now() -> u64 {
    crate::arch::time::monotonic_ns()
}

/// Sleep for a time that varies with `step` and is no whole tick, so that the
/// deadline timer ends the sleep, not the tick.
fn nap(step: u64) {
    task::wait_sleep_ns(now() + 300_000 + step * 137_000 % 1_900_000);
}

/// Poll `ready` for [`PATIENCE_NS`], sleeping in between.
fn within_patience(mut ready: impl FnMut() -> bool) -> bool {
    let end = now() + PATIENCE_NS;
    loop {
        if ready() {
            return true;
        }
        if now() > end {
            return false;
        }
        nap(1);
    }
}

/// One signal per round to each of `runners`, sent to the thread in one round
/// and to its process in the next pair. Returns how many were sent to a
/// program that was switched out inside the kernel.
fn rounds(runners: &[Runner], count: u32) -> Result<u32, String> {
    let mut inside = 0;
    for round in 1..=count {
        nap(u64::from(round));
        for runner in runners {
            inside += u32::from(task::switch::yielding(runner.slot));
            let info = SigInfo::kernel();
            if round / 2 % 2 == 0 {
                signal::send_tid(task::KERNEL_TASK, runner.slot, signal::SIGUSR1, info)
            } else {
                signal::send_to_slot(task::KERNEL_TASK, runner.slot, signal::SIGUSR1, info)
            }
            .map_err(|error| format!("round {round}: send: {error:?}"))?;
            runner.set_word(STARTED, round);
        }
        for runner in runners {
            let ended =
                within_patience(|| runner.word(FINISHED) == round || runner.word(RESULT) != 0);
            check!(
                ended && runner.word(RESULT) == 0,
                "round {round}: task {} lost its signal ({}): handled {}, pending {:#x}, blocked {:#x}, {:?}",
                runner.slot,
                if ended { "blocked while pending" } else { "asleep" },
                runner.word(HANDLED),
                signal::pending(runner.slot),
                signal::blocked(runner.slot),
                task::harness::state(runner.slot)
            );
        }
    }
    Ok(inside)
}

fn run(name: &str, tasks: usize, count: u32) -> Result<(), String> {
    with_tasks(&signal_program::waiter(), tasks, |runners| {
        let inside = rounds(runners, count)?;
        crate::trace::test!("{name}:INFO:rounds={count} tasks={tasks} inside={inside}");
        check!(
            inside > 0,
            "no program was ever switched out inside the kernel: the case was not staged"
        );
        Ok(())
    })
}

/// The handler runs before the program's next call blocks the signal or
/// sleeps, in every round.
pub fn signal_before_a_call_is_not_lost() -> Result<(), String> {
    run("task_signal_before_a_call_is_not_lost", 1, 40)
}

/// Soak: four programs preempting one another, 500 signals each.
pub fn soak_signal_before_a_call() -> Result<(), String> {
    run("task_signal_soak_before_a_call", 4, 500)
}

/// The native gate has the same last step: a `SIGTERM` that arrives there
/// ends the program at its next native call instead of leaving it asleep.
pub fn sigterm_before_a_native_call_is_not_lost() -> Result<(), String> {
    let mut inside = 0;
    for generation in 0..12 {
        with_tasks(&signal_program::native_sleeper(), 1, |runners| {
            let runner = runners.first().ok_or("no task")?;
            nap(generation);
            inside += u32::from(task::switch::yielding(runner.slot));
            send(runner.slot, signal::SIGTERM)?;
            runner.set_word(STARTED, 1);
            check!(
                within_patience(|| task::harness::state(runner.slot) == Some(TaskState::Done)),
                "generation {generation}: SIGTERM did not end the task ({:?}, pending {:#x})",
                task::harness::state(runner.slot),
                signal::pending(runner.slot)
            );
            Ok(())
        })?;
    }
    check!(
        inside > 0,
        "no program was ever switched out inside the kernel: the case was not staged"
    );
    Ok(())
}
