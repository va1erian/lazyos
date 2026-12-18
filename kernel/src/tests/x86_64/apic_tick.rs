//! The APIC tick that also serves deadlines (`arch::tick_timer`): the pure
//! decisions everywhere, and on an image whose tick is the APIC timer
//! (`LAZYOS_TIMER=lapic`, or a PC with a gated PIT) the live timer in each
//! mode the CPU has (TSC-deadline, one-shot): arming state, reprogramming
//! races, sleep accuracy, a soak of thousands of sub-tick sleeps, and the
//! tick's own accounting through all of it.

use crate::arch::tick_source;
use crate::arch::tick_timer::{self, Mode};
use crate::arch::{event_timer, lapic, time};
use crate::task::WakeReason;
use crate::tests::deadline_suite::live::{judge_row, measure, Lateness};
use crate::tests::deadline_suite::{accelerated, kernel_only, soak, with_tick, Rng};
use crate::tests::x86::hypervisor::hypervisor;
use crate::tests::*;

/// The pure rules: mode choice, the tick schedule, and the conversions.
pub fn rules() -> Result<(), String> {
    use tick_timer::{choose, counts_for_cycles, following_boundary};
    check!(
        choose(true, true, true, "") == Mode::TscDeadline,
        "tsc-deadline"
    );
    check!(
        choose(true, false, true, "") == Mode::OneShot,
        "variant TSC"
    );
    check!(
        choose(false, true, true, "") == Mode::OneShot,
        "no tsc-deadline"
    );
    check!(
        choose(true, true, true, "oneshot") == Mode::OneShot,
        "forced one-shot"
    );
    check!(
        choose(true, true, true, "0") == Mode::Periodic,
        "switched off"
    );
    check!(
        choose(true, true, false, "") == Mode::Periodic,
        "uncalibrated"
    );
    // The schedule moves by whole periods from the boundary, never from now.
    check!(following_boundary(1000, 1003, 100) == 1100, "one period");
    check!(
        following_boundary(1000, 1100, 100) == 1200,
        "on the boundary"
    );
    check!(following_boundary(1000, 1350, 100) == 1400, "three missed");
    check!(following_boundary(1000, 990, 100) == 1100, "a little early");
    check!(
        following_boundary(u64::MAX - 5, u64::MAX, 100) == u64::MAX,
        "saturates"
    );
    check!(
        following_boundary(0, 5, 0) == 6,
        "a zero period cannot loop"
    );
    // QEMU: 3.69 GHz TSC, 62.5 MHz divided APIC: 10 ms = 625000 counts.
    let (tsc_hz, apic) = (3_690_000_000u64, 62_500_000u64);
    check!(
        counts_for_cycles(tsc_hz / 100, apic, tsc_hz) == 625_000,
        "10 ms"
    );
    check!(
        counts_for_cycles(0, apic, tsc_hz) == 1,
        "a passed target fires"
    );
    check!(
        counts_for_cycles(u64::MAX, apic, tsc_hz) == u32::MAX,
        "clamped"
    );
    check!(counts_for_cycles(5, apic, 0) >= 1, "no TSC rate");
    // ns -> TSC cycles rounds up (never early) and cannot overflow.
    check!(
        event_timer::cycles_for(1, 36_900_000) == 4,
        "1 ns rounds up"
    );
    check!(
        event_timer::cycles_for(10_000_000, 36_900_000) == 36_900_000,
        "a tick"
    );
    check!(
        event_timer::cycles_for(u64::MAX, u64::MAX) == u64::MAX,
        "saturates"
    );
    Ok(())
}

/// The modes this machine can run the merged tick in (none unless the APIC
/// is the tick and serves deadlines).
fn modes() -> alloc::vec::Vec<Mode> {
    if !tick_timer::active() {
        return alloc::vec::Vec::new();
    }
    let mut modes = alloc::vec![Mode::OneShot];
    if tick_timer::tsc_deadline_usable() {
        modes.insert(0, Mode::TscDeadline);
    }
    modes
}

/// Run `body` once per mode, the timer switched to it with interrupts off,
/// then restore the boot mode. Reports when there is nothing to run.
fn each_mode(name: &str, mut body: impl FnMut(Mode) -> Result<(), String>) -> Result<(), String> {
    let modes = modes();
    if modes.is_empty() {
        crate::trace::test!("{name}:INFO:skipped: the APIC is not a merged tick here");
        return Ok(());
    }
    let boot = tick_timer::mode();
    let mut result = Ok(());
    for mode in modes {
        crate::arch::irq::without(|| tick_timer::switch_mode_for_test(mode));
        result = body(mode).map_err(|e| format!("{}: {e}", mode.name()));
        if result.is_err() {
            break;
        }
    }
    crate::arch::irq::without(|| tick_timer::switch_mode_for_test(boot));
    result
}

/// The hardware is armed for `min(next tick, deadline)`, on the vector that
/// names it, in the LVT mode of `mode`.
fn consistent(mode: Mode) -> Result<(), String> {
    let (next_tick, deadline, armed, vector) = tick_timer::state();
    let (want, want_vector) = if deadline < next_tick {
        (deadline, event_timer::VECTOR)
    } else {
        (next_tick, lapic::TIMER_VECTOR)
    };
    check!(
        armed == want && vector == want_vector,
        "armed {armed} on {vector:#x}, want {want} on {want_vector:#x} (tick {next_tick}, deadline {deadline})"
    );
    check!(
        lapic::timer_vector() == vector,
        "LVT vector {:#x}",
        lapic::timer_vector()
    );
    check!(
        lapic::timer_in_tsc_deadline_mode() == (mode == Mode::TscDeadline),
        "LVT mode"
    );
    Ok(())
}

/// Reprogramming: an earlier deadline replaces the armed one, a past one is
/// armed at least the minimum interval ahead, one past the tick boundary
/// leaves the tick armed, and none falls back to the tick, never stopped.
pub fn rearm_races() -> Result<(), String> {
    kernel_only();
    each_mode("deadline_apic_tick_rearm_races", |mode| {
        crate::arch::irq::without(|| {
            let now = time::monotonic_ns();
            let tsc = || crate::arch::time::cycles();
            event_timer::program(Some(now + 3_000_000), now);
            consistent(mode)?;
            let (_, late, ..) = tick_timer::state();
            event_timer::program(Some(now + 500_000), now);
            consistent(mode)?;
            let (_, early, ..) = tick_timer::state();
            check!(early < late, "an earlier deadline did not replace {late}");
            let before = tsc();
            event_timer::program(Some(now.saturating_sub(1_000_000)), now);
            consistent(mode)?;
            let (_, past, ..) = tick_timer::state();
            check!(past > before, "a past deadline armed in the past");
            event_timer::program(Some(now + 50_000_000), now);
            consistent(mode)?;
            let (_, _, _, vector) = tick_timer::state();
            check!(
                vector == lapic::TIMER_VECTOR,
                "a deadline past the tick armed it"
            );
            event_timer::program(None, now);
            consistent(mode)?;
            let (tick, deadline, armed, _) = tick_timer::state();
            check!(
                deadline == u64::MAX && armed == tick,
                "none did not fall back to the tick"
            );
            Ok(())
        })
    })
}

/// Counters the tick moves: ticks, caught-up periods, and what was charged.
#[derive(Clone, Copy)]
struct Books {
    ticks: u64,
    missed: u64,
    charged: u64,
    tsc: u64,
}

/// Read with interrupts off: `cpu_ticks` takes the task table, and a tick
/// that found it held would be counted but not charged (#382).
fn books() -> Books {
    crate::arch::irq::without(|| Books {
        ticks: task::ticks(),
        missed: time::missed_ticks(),
        charged: task::cpu_ticks(task::KERNEL_TASK) + task::idle_ticks(),
        tsc: crate::arch::time::cycles(),
    })
}

/// Slack for the tick books: a vCPU the host stalls can round a catch-up
/// (`time::advance`) by a period each time, and a tick that finds the
/// table held is counted but not charged. A deadline counted as a tick
/// adds one per sleep (hundreds here), far past this.
fn slack(periods: u64) -> u64 {
    3 + periods / 10
}

/// `TICKS` follows the TSC within [`slack`] over `before..after`.
fn ticks_follow_tsc(before: Books, after: Books) -> Result<(), String> {
    let per_tick = time::cycles_per_tick().max(1);
    let elapsed = (after.tsc - before.tsc) / per_tick;
    let ticks = after.ticks - before.ticks;
    check!(
        ticks + slack(elapsed) >= elapsed && ticks <= elapsed + slack(elapsed),
        "{ticks} ticks over {elapsed} periods of TSC"
    );
    Ok(())
}

/// Deadline interrupts are not ticks: `TICKS` follows the TSC, and (one
/// CPU) the tick entries charged one period each, never more.
fn tick_books_exact(before: Books, after: Books) -> Result<(), String> {
    ticks_follow_tsc(before, after)?;
    if task::idle::running_cpus() == 1 {
        let ticks = after.ticks - before.ticks;
        let entries = ticks - (after.missed - before.missed);
        let charged = after.charged - before.charged;
        check!(
            charged <= entries && charged + slack(entries) >= entries,
            "{charged} periods charged for {entries} tick entries"
        );
    }
    Ok(())
}

/// Sleeps of 100 µs to 3.3 ms in each mode: never early, and fewer ticks
/// than sleeps go by (a tick-granular timer needs one per sleep, whatever
/// the host load); under acceleration, the median within 200 µs. The tick
/// keeps its books exact throughout.
pub fn accuracy() -> Result<(), String> {
    kernel_only();
    let strict = accelerated();
    each_mode("deadline_apic_tick_accuracy", |mode| {
        with_tick(|| {
            for (ns, rounds) in [(100_000u64, 50usize), (1_000_000, 50), (3_300_000, 20)] {
                let before = books();
                let row = |ns, rounds| -> Result<Lateness, String> {
                    let lateness = measure(ns, rounds)?;
                    crate::trace::test!(
                        "deadline_apic_tick_accuracy:INFO:{} {} us x{rounds}: late median {} us, worst {} us",
                        mode.name(),
                        ns / 1000,
                        lateness.median / 1000,
                        lateness.worst / 1000
                    );
                    Ok(lateness)
                };
                judge_row(ns, rounds, strict, false, || row(ns, rounds))?;
                let after = books();
                tick_books_exact(before, after)?;
                if ns == 100_000 {
                    let ticks = after.ticks - before.ticks;
                    check!(
                        ticks < rounds as u64 * 3 / 4,
                        "{rounds} sleeps of 100 us took {ticks} ticks: tick granular"
                    );
                }
            }
            Ok(())
        })
    })
}

/// Many timers at once in each mode: the thread soak (eight threads arming
/// sub-tick deadlines while the kernel task cancels some) on the merged
/// tick, so earlier deadlines keep replacing armed ones.
pub fn many_timers() -> Result<(), String> {
    each_mode("deadline_apic_tick_many_timers", |_| {
        let before = books();
        soak::thread_soak()?;
        let after = books();
        // Threads ran: only the TSC check of the books holds here.
        ticks_follow_tsc(before, after)
    })
}

/// Mask/unmask rounds in [`mask_toggle_races`], per mode.
const TOGGLES: usize = 400;

/// Line 0 masked and unmasked with interrupts on (as the timer suite and
/// drivers do) while ticks and deadlines fire: after every round the timer
/// is armed for `min(tick, deadline)` on the vector the LVT carries, sleeps
/// still end on time (never early, the tick never lost), and no extra tick
/// is counted: `TICKS` never runs ahead of the TSC.
pub fn mask_toggle_races() -> Result<(), String> {
    use crate::arch::irqchip;
    kernel_only();
    each_mode("deadline_apic_tick_mask_toggle_races", |mode| {
        let before = books();
        let result = with_tick(|| {
            for round in 0..TOGGLES {
                let now = time::monotonic_ns();
                // A deadline due about when the mask comes back on.
                crate::arch::irq::without(|| {
                    event_timer::program(Some(now + 40_000 + (round as u64 % 7) * 10_000), now)
                });
                irqchip::set_masked(0, true);
                spin_ns(30_000);
                irqchip::set_masked(0, false);
                crate::arch::irq::without(|| consistent(mode))?;
                let deadline = time::monotonic_ns() + 150_000;
                let reason = task::idle_ns(deadline);
                check!(reason == WakeReason::TimedOut, "round {round}: {reason:?}");
                check!(
                    time::monotonic_ns() >= deadline,
                    "round {round}: woke early"
                );
            }
            Ok(())
        });
        result?;
        let after = books();
        let per_tick = time::cycles_per_tick().max(1);
        let elapsed = (after.tsc - before.tsc) / per_tick;
        let ticks = after.ticks - before.ticks;
        crate::trace::test!(
            "deadline_apic_tick_mask_toggle_races:INFO:{} {TOGGLES} toggles: {ticks} ticks over {elapsed} periods",
            mode.name()
        );
        // Masked stretches may drop a boundary, never add one.
        check!(
            ticks <= elapsed + slack(elapsed),
            "{ticks} ticks over {elapsed} periods of TSC"
        );
        check!(ticks > 0, "no tick in {elapsed} periods");
        Ok(())
    })
}

/// Busy-wait `ns` on the TSC.
fn spin_ns(ns: u64) {
    let cycles = event_timer::cycles_for(ns, time::cycles_per_tick());
    let start = crate::arch::time::cycles();
    while crate::arch::time::cycles().wrapping_sub(start) < cycles {
        core::hint::spin_loop();
    }
}

/// Sleeps in the soak, per mode.
const SOAK_SLEEPS: usize = 3000;

/// Thousands of sleeps of 100 µs to 2 ms at random: none early, the
/// overshoot bounded (under acceleration: the median within 200 µs and no
/// more than 1% beyond 1 ms; everywhere: well below one tick per sleep),
/// and the tick's books exact over the whole soak.
pub fn soak() -> Result<(), String> {
    kernel_only();
    let strict = accelerated();
    each_mode("deadline_apic_tick_soak", |mode| {
        let mut rng = Rng(0x5EED_0000 ^ mode.name().len() as u64);
        let mut late = alloc::vec::Vec::with_capacity(SOAK_SLEEPS);
        let before = books();
        let mut asked = 0;
        let result = with_tick(|| {
            for _ in 0..SOAK_SLEEPS {
                let ns = 100_000 + rng.below(1_900_000);
                asked += ns;
                let deadline = time::monotonic_ns() + ns;
                let reason = task::idle_ns(deadline);
                let now = time::monotonic_ns();
                check!(reason == WakeReason::TimedOut, "reason {reason:?}");
                check!(
                    now >= deadline,
                    "a {ns} ns sleep returned {} ns early",
                    deadline - now
                );
                late.push(now - deadline);
            }
            Ok(())
        });
        result?;
        let after = books();
        late.sort_unstable();
        let (median, p99, worst) = (
            late[late.len() / 2],
            late[late.len() * 99 / 100],
            late[late.len() - 1],
        );
        let ticks = after.ticks - before.ticks;
        crate::trace::test!(
            "deadline_apic_tick_soak:INFO:{} {SOAK_SLEEPS} sleeps ({} ms asked) in {ticks} ticks: late median {} us, p99 {} us, worst {} us",
            mode.name(),
            asked / 1_000_000,
            median / 1000,
            p99 / 1000,
            worst / 1000
        );
        tick_books_exact(before, after)?;
        // Tick granular, each sleep would end on a boundary: at least one
        // tick per sleep. Exact, the ticks are the time asked plus overshoot.
        check!(
            ticks < SOAK_SLEEPS as u64 * 3 / 4,
            "{SOAK_SLEEPS} sleeps took {ticks} ticks: tick granular"
        );
        if strict {
            check!(median <= 200_000, "median {} us late", median / 1000);
            check!(p99 <= 1_000_000, "p99 {} us late", p99 / 1000);
        }
        Ok(())
    })
}

/// Boot armed the deadline timer (unless the image was built without it):
/// with the PIT as the tick, the APIC one-shot; with the APIC as the tick,
/// the merged tick (`tick_timer`), which serves deadlines exactly when it
/// is not periodic.
pub fn event_timer_boot() -> Result<(), String> {
    let info = tick_source::info().ok_or("tick_source::init never ran")?;
    crate::trace::test!(
        "deadline_event_timer_boot:INFO:tick={} event_timer={} rate={} apic_mode={} hypervisor={:?}",
        if info.lapic { "lapic" } else { "pit" },
        event_timer::available(),
        event_timer::rate(),
        tick_timer::mode().name(),
        hypervisor().map(|s| alloc::string::String::from_utf8_lossy(&s).into_owned())
    );
    let off = option_env!("LAZYOS_EVENT_TIMER") == Some("0");
    if info.lapic {
        check!(
            event_timer::available() == tick_timer::active(),
            "the deadline timer and the merged APIC tick disagree"
        );
        check!(
            off != tick_timer::active() || time::cycles_per_tick() == 0,
            "APIC tick mode {} with LAZYOS_EVENT_TIMER={:?}",
            tick_timer::mode().name(),
            option_env!("LAZYOS_EVENT_TIMER")
        );
    } else if !off && info.source != "none" {
        check!(
            event_timer::available(),
            "the PIT is the tick but no deadline timer"
        );
    }
    Ok(())
}

/// The deadline timer's count conversion (run inside
/// `deadline_queue_past_and_wrap`, beside the tick conversions).
pub fn counts_for_rules() -> Result<(), String> {
    use event_timer::counts_for;
    check!(counts_for(0, 62_500_000) == 1, "zero interval");
    check!(
        counts_for(1_000_000, 62_500_000) == 62_500,
        "1 ms at 62.5 MHz"
    );
    check!(counts_for(u64::MAX, u64::MAX) == u32::MAX, "clamped");
    Ok(())
}
