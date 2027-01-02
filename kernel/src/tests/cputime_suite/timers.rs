//! Timers on processor time, and the wall clock being set under the others.

use super::clocks::{clock_of, gettime};
use super::*;
use crate::latency::window;
use crate::task::itimer;
use crate::task::signal::{bit, SIGCONT, SIGSTOP, SIGUSR1};
use crate::wallclock;

const CREATE: u64 = 222;
const SETTIME: u64 = 223;
const GETTIME: u64 = 224;
const OVERRUN: u64 = 225;
const DELETE: u64 = 226;
const ABSOLUTE: u64 = 1;
const SEC: u64 = 1_000 * MS;

/// A timer of the current process on `clock` that sends `signo`.
pub(super) fn create(clock: u64, signo: u8) -> Result<u64, String> {
    let event = [0u64, u64::from(signo), 0, 0, 0, 0, 0, 0];
    let mut id = -1i32;
    let at = [clock, event.as_ptr() as u64, &raw mut id as u64, 0];
    match sys(CREATE, at) {
        0 => Ok(id as u64),
        errno => Err(format!("timer_create({clock:#x}) = {errno:#x}")),
    }
}

/// `timer_settime(id)` for `value` and then every `interval` ns.
pub(super) fn arm(id: u64, flags: u64, value: u64, interval: u64) -> Result<(), String> {
    let spec = [interval / SEC, interval % SEC, value / SEC, value % SEC];
    match sys(SETTIME, [id, flags, spec.as_ptr() as u64, 0]) {
        0 => Ok(()),
        errno => Err(format!("timer_settime({value}) = {errno:#x}")),
    }
}

/// What the timer has left, in ns.
fn left(id: u64) -> u64 {
    let mut spec = [0u64; 4];
    sys(GETTIME, [id, spec.as_mut_ptr() as u64, 0, 0]);
    spec[2] * SEC + spec[3]
}

/// The tick finds the current task running in the program.
fn tick() {
    task::itimer_tick_for_test(1, true);
}

/// Whether `signo` waits for `slot`; it does not any more after.
fn taken(slot: usize, signo: u8) -> bool {
    signal::take(slot, bit(signo)).is_some()
}

/// One on the time of the process: it runs out when the process has run as long as
/// that, whichever thread did, and not by others' running; repeats; and can be set
/// for a time of the clock.
pub fn on_it() -> Result<(), String> {
    fresh();
    let (pid, other) = (fork()?, fork()?);
    let thread = thread_of(pid)?;
    task::harness::switch_current(pid);
    let id = create(2, SIGUSR1)?;
    arm(id, 0, 4 * MS, 0)?;
    run(other, 6 * MS);
    tick();
    check!(!taken(pid, SIGUSR1), "another's time counted");
    check!((1..=4 * MS).contains(&left(id)), "{} ns are left", left(id));
    run(thread, 4 * MS);
    tick();
    check!(taken(pid, SIGUSR1), "it did not run out");
    check!(left(id) == 0, "{} ns are left after", left(id));
    tick();
    check!(!taken(pid, SIGUSR1), "it ran out twice");
    // Every 1 ms; what passes between two ticks is counted.
    arm(id, 0, MS, MS)?;
    spin(5 * MS);
    tick();
    check!(taken(pid, SIGUSR1), "the first of many");
    let missed = sys(OVERRUN, [id, 0, 0, 0]);
    check!((4..1_000).contains(&missed), "{missed} missed of 5 ms");
    let now = gettime(2).map_err(|e| format!("{e:#x}"))?;
    arm(id, ABSOLUTE, now + 2 * MS, 0)?;
    tick();
    let early = taken(pid, SIGUSR1) && gettime(2).is_ok_and(|then| then < now + 2 * MS);
    check!(!early, "before its time");
    spin(3 * MS);
    tick();
    check!(left(id) == 0, "{} ns are left", left(id));
    itimer::check_for_test()?;
    // It is no clock to sleep or wait by for another process.
    let theirs = clock_of(other, false, 2);
    check!(create(theirs, SIGUSR1).is_err(), "another's clock");
    check!(sys(DELETE, [id, 0, 0, 0]) == 0, "timer_delete");
    itimer::check_for_test()?;
    end(&[pid, other, thread])
}

/// One on the time of a thread counts that thread's alone, and a later thread in
/// the same slot does not inherit it.
pub fn of_a_thread() -> Result<(), String> {
    fresh();
    let pid = fork()?;
    let thread = thread_of(pid)?;
    task::harness::switch_current(pid);
    let id = create(clock_of(thread, true, 2), SIGUSR1)?;
    arm(id, 0, 3 * MS, 0)?;
    spin(5 * MS);
    tick();
    check!(!taken(pid, SIGUSR1), "the time of another thread counted");
    task::harness::switch_current(thread);
    tick();
    check!(!taken(pid, SIGUSR1), "it had not run yet");
    spin(3 * MS);
    tick();
    task::harness::switch_current(pid);
    check!(taken(pid, SIGUSR1), "it did not run out");
    arm(id, 0, MS, 0)?;
    task::harness::finish(thread, 0);
    task::harness::simulate_tick();
    task::harness::switch_current(pid);
    task::reclaim_pending();
    let next = thread_of(pid)?;
    check!(next == thread, "the slot was not used again");
    task::harness::switch_current(next);
    spin(2 * MS);
    tick();
    task::harness::switch_current(pid);
    check!(!taken(pid, SIGUSR1), "a later thread drove it");
    sys(DELETE, [id, 0, 0, 0]);
    end(&[pid, next])
}

/// What is armed for a time of the wall clock expires when that says so, whoever
/// sets it; what is armed for a while does not care.
pub fn follow_the_wall() -> Result<(), String> {
    fresh();
    let pid = fork()?;
    task::harness::switch_current(pid);
    let (was, _) = wallclock::now_ns();
    let set = |ahead: i64| {
        let passed = (wallclock::now_ns().0 - was).rem_euclid(100);
        wallclock::set(was + passed + ahead, 0);
    };
    let (at, after) = (create(0, 10)?, create(0, 12)?);
    let wall = |ahead: u64| (was as u64 + ahead) * SEC;
    arm(at, ABSOLUTE, wall(5_000), 1_000 * SEC)?;
    arm(after, 0, 5_000 * SEC, 0)?;
    let result = (|| {
        itimer::fire_due(monotonic_ns());
        check!(!taken(pid, 10), "at once");
        set(-10_000);
        check!(left(at) > 14_000 * SEC, "back: {} s", left(at) / SEC);
        set(4_000);
        itimer::fire_due(monotonic_ns());
        check!(!taken(pid, 10), "1000 s early");
        // Three more of its periods are over by then.
        set(8_500);
        itimer::fire_due(monotonic_ns());
        check!(taken(pid, 10), "3500 s late");
        let missed = sys(OVERRUN, [at, 0, 0, 0]);
        check!(missed == 3, "{missed} periods missed");
        check!(left(at) <= 500 * SEC, "next in {} s", left(at) / SEC);
        let other = left(after);
        check!(
            !taken(pid, 12) && (4_900 * SEC..=5_000 * SEC).contains(&other),
            "the other has {other} ns left"
        );
        itimer::check_for_test().map_err(String::from)
    })();
    set(0);
    result?;
    for id in [at, after] {
        sys(DELETE, [id, 0, 0, 0]);
    }
    end(&[pid])
}

/// A timer that repeats faster than the kernel looks at it costs no more for that,
/// and the periods are all counted, up to the most the count can be.
pub fn too_fast() -> Result<(), String> {
    fresh();
    let pid = fork()?;
    task::harness::switch_current(pid);
    let id = create(1, SIGUSR1)?;
    arm(id, 0, MS, 2)?;
    let (start, before) = (monotonic_ns(), itimer::fired_total());
    itimer::fire_due(start + 2 * MS);
    check!(itimer::fired_total() == before + 1, "not fired");
    let next = itimer::next_deadline().ok_or("not armed")?;
    check!(
        next >= start + 2 * MS + itimer::MIN_INTERVAL_NS,
        "again after {} ns",
        next - start - 2 * MS
    );
    // Nobody has looked at the next ones yet, so they are not counted twice.
    let first = sys(OVERRUN, [id, 0, 0, 0]);
    itimer::fire_due(start + 12 * MS);
    let counted = sys(OVERRUN, [id, 0, 0, 0]);
    check!(first < 1_000_000, "{first} periods in 1 ms");
    // From 1 ms (armed a moment before `start`) to 12 ms, by twos.
    check!(
        (5_500_000..8_000_000).contains(&counted),
        "{counted} periods in 11 ms"
    );
    itimer::fire_due(start + 10 * SEC);
    let most = sys(OVERRUN, [id, 0, 0, 0]);
    check!(most == i32::MAX as u64, "{most} is not the most");
    sys(DELETE, [id, 0, 0, 0]);
    end(&[pid])
}

/// Between two looks a timer that repeats says what is left of its period, and a
/// tick inside a long system call is a look too, though the caller blocks after.
pub fn between_looks() -> Result<(), String> {
    fresh();
    let pid = fork()?;
    task::harness::switch_current(pid);
    let id = create(2, SIGUSR1)?;
    arm(id, 0, MS / 10, MS)?;
    let mut most = 0;
    for _ in 0..20 {
        spin(MS / 7);
        let now = left(id);
        check!((1..=MS).contains(&now), "{now} ns left of 1 ms");
        most = most.max(now);
    }
    check!(most > MS / 4, "at most {most} ns are left");
    check!(!taken(pid, SIGUSR1), "sent without a look");
    let blocked = task::TaskState::Blocked {
        wait: task::WaitKind::Sleep,
        deadline: None,
    };
    task::harness::set_state(pid, blocked);
    task::itimer_tick_for_test(1, false);
    check!(taken(pid, SIGUSR1), "a look at one that blocks");
    // The return from a call that took a tick looks as well, and no other does.
    spin(MS);
    window::note_deferred();
    task::irqwork::at_syscall_exit();
    check!(!taken(pid, SIGUSR1), "a look without a tick");
    window::add_uncharged_for_test(1);
    window::note_deferred();
    task::irqwork::at_syscall_exit();
    window::take_uncharged();
    check!(taken(pid, SIGUSR1), "no look at the end of the call");
    sys(DELETE, [id, 0, 0, 0]);
    end(&[pid])
}

/// A timer may send `SIGCONT`, and a process that has stopped goes on by it though
/// it ignores the signal.
pub fn sigcont() -> Result<(), String> {
    fresh();
    let pid = fork()?;
    signal::set_blocked(pid, 0);
    task::harness::switch_current(pid);
    let id = create(1, SIGCONT)?;
    arm(id, 0, MS, MS)?;
    task::harness::switch_current(task::KERNEL_TASK);
    let (start, before) = (monotonic_ns(), itimer::fired_total());
    itimer::fire_due(start + 2 * MS);
    check!(itimer::fired_total() == before, "sent, but it runs");
    let info = signal::SigInfo::kernel();
    signal::send_to_slot(task::KERNEL_TASK, pid, SIGSTOP, info).map_err(|e| format!("{e:?}"))?;
    let stands = || !matches!(task::harness::state(pid), Some(task::TaskState::Runnable));
    check!(stands(), "it did not stop");
    itimer::fire_due(start + 4 * MS);
    check!(!stands(), "it did not go on");
    // A stop that is blocked and waits is taken back, as by any other SIGCONT.
    const SIGTSTP: u8 = 20;
    signal::set_blocked(pid, bit(SIGTSTP));
    for (nth, whole) in [(3, true), (4, false)] {
        let sent = if whole {
            signal::send_to_slot(task::KERNEL_TASK, pid, SIGTSTP, info)
        } else {
            signal::send_to_thread(task::KERNEL_TASK, pid, SIGTSTP, info)
        };
        sent.map_err(|e| format!("{e:?}"))?;
        itimer::fire_due(start + 2 * nth * MS);
        check!(!taken(pid, SIGTSTP), "the stop still waits ({whole})");
    }
    task::harness::switch_current(pid);
    sys(DELETE, [id, 0, 0, 0]);
    end(&[pid])
}
