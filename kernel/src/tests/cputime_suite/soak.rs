//! Many switches, many generations, many timers.

use super::timers::{arm, create};
use super::*;
use crate::task::itimer;

/// Among thousands of switches no time is lost and none is counted twice: what the
/// tasks have together is what passed.
pub fn switches() -> Result<(), String> {
    const ROUNDS: usize = 20_000;
    fresh();
    let slots = [fork()?, fork()?, fork()?];
    let all = || -> Result<u64, String> {
        let mut sum = of(Whose::Thread(task::KERNEL_TASK))?.total();
        for slot in slots {
            sum += of(Whose::Process(slot))?.total();
        }
        Ok(sum)
    };
    let (outside, before, inside) = (clock_ns(), all()?, clock_ns());
    for round in 0..ROUNDS {
        task::harness::switch_current(slots[round % 3]);
        if round % 7 == 0 {
            task::harness::switch_current(task::KERNEL_TASK);
        }
    }
    task::harness::switch_current(task::KERNEL_TASK);
    let (least, after) = (clock_ns() - inside, all()?);
    let most = clock_ns() - outside;
    let ran = after - before;
    // A few nanoseconds a slot are lost in the conversion.
    check!(within(ran, (least, most)), "{ran} of {least} to {most} ns");
    for slot in slots {
        check!(of(Whose::Process(slot))?.total() > 0, "{slot} never ran");
    }
    end(&slots)
}

/// Generation after generation a parent's "children" time grows by what each child
/// ran for, and by nothing else.
pub fn generations() -> Result<(), String> {
    const ROUNDS: u64 = 300;
    fresh();
    let parent = fork()?;
    task::harness::switch_current(parent);
    let (mut least, mut most) = (0, 0);
    for round in 0..ROUNDS {
        let child = fork()?;
        let (low, high) = run(child, 50_000);
        least += low;
        most += high;
        let own = of(Whose::Process(child))?;
        let before = cputime::of_children();
        task::harness::finish(child, 0);
        check!(task::reap_child().is_some(), "round {round}: not reaped");
        let mut want = before;
        want.add(own);
        let got = cputime::of_children();
        check!(got == want, "round {round}: {got:?}, not {want:?}");
    }
    let sum = cputime::of_children().total();
    // Each child's own time loses a nanosecond at most.
    check!(
        (least.saturating_sub(ROUNDS * 1_000)..=most + 1_000).contains(&sum),
        "{sum} of {least} to {most}"
    );
    end(&[parent])
}

/// Timers on both kinds of processor time come and go with the processes that have
/// them, and the counts that the tick asks stay right.
pub fn timers() -> Result<(), String> {
    const ROUNDS: u64 = 300;
    fresh();
    let fired = itimer::fired_total();
    for round in 0..ROUNDS {
        let pid = fork()?;
        task::harness::switch_current(pid);
        for nth in 0..4 {
            let id = create(2 + nth % 2, 10)?;
            arm(id, 0, 20_000 + nth * 20_000, (round % 3) * 30_000)?;
        }
        itimer::check_for_test().map_err(|e| format!("round {round}: {e}"))?;
        check!(itimer::clock_timers_armed() == 4, "round {round}: armed");
        for _ in 0..3 {
            spin(30_000);
            task::itimer_tick_for_test(1, true);
        }
        itimer::check_for_test().map_err(|e| format!("round {round}: {e}"))?;
        // Nothing repeats in every third round, so nothing is left.
        let armed = itimer::clock_timers_armed();
        check!(
            armed == if round % 3 == 0 { 0 } else { 4 },
            "round {round}: {armed} are armed"
        );
        end(&[pid])?;
        check!(itimer::clock_timers_armed() == 0, "round {round}: left");
    }
    let sent = itimer::fired_total() - fired;
    check!(sent >= ROUNDS, "{sent} signals in {ROUNDS} rounds");
    Ok(())
}
