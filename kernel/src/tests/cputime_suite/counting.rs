//! What is counted, and for whom.

use super::*;
use crate::latency::irqoff;

/// A task has the time that it ran for, and none of the time others did.
pub fn runs_only() -> Result<(), String> {
    fresh();
    let (a, b) = (fork()?, fork()?);
    check!(of(Whose::Process(a))? == Spent::default(), "before it ran");
    let (mut for_a, mut for_b) = ((0, 0), (0, 0));
    for _ in 0..5 {
        for (slot, sum) in [(a, &mut for_a), (b, &mut for_b)] {
            let (least, most) = run(slot, MS);
            *sum = (sum.0 + least, sum.1 + most);
        }
        spin(MS);
    }
    for (slot, sum) in [(a, for_a), (b, for_b)] {
        for whose in [Whose::Process(slot), Whose::Thread(slot)] {
            let got = of(whose)?.total();
            check!(within(got, sum), "{whose:?}: {got} of {sum:?}");
        }
    }
    // While it runs, time goes on without a switch.
    task::harness::switch_current(a);
    let first = of(Whose::Process(a))?.total();
    let passed = spin(MS);
    let second = of(Whose::Process(a))?.total();
    check!(
        second - first + 1_000 >= passed,
        "{first}, then {second} after {passed}"
    );
    // A slot used again starts at nothing.
    end(&[a, b])?;
    let next = fork()?;
    check!(next == a || next == b, "{next} is a new slot");
    check!(of(Whose::Process(next))? == Spent::default(), "a used slot");
    end(&[next])
}

/// The time inside a system call is the kernel's, also while the call is still on,
/// and a call that gives the processor away is not in it meanwhile.
pub fn kernel_part() -> Result<(), String> {
    const GETPID: u64 = 39;
    fresh();
    let (a, b) = (fork()?, fork()?);
    task::harness::switch_current(a);
    let user = spin(MS);
    // The call may take longer than the spins in it: the kernel logs that it kept
    // the interrupts off for so long, over the serial port.
    let entered = clock_ns();
    irqoff::enter_linux(GETPID);
    let mut system = spin(2 * MS);
    let inside = of(Whose::Process(a))?;
    let (others, _) = irqoff::paused(|| run(b, 3 * MS));
    system += spin(MS);
    irqoff::exit();
    let most = clock_ns() - entered - others;
    let (_, after) = (spin(MS), of(Whose::Process(a))?);
    task::harness::switch_current(task::KERNEL_TASK);
    check!(
        inside.user + 1_000 >= user && inside.user < user + MS,
        "{inside:?} inside, {user} before"
    );
    check!(inside.system + 1_000 >= 2 * MS, "{inside:?} inside");
    check!(
        within(after.system, (system, most)),
        "{after:?}, {system} to {most} in the kernel"
    );
    check!(after.user + 1_000 >= user + MS, "{after:?}");
    let other = of(Whose::Process(b))?;
    check!(
        other.system == 0 && other.user + 1_000 >= 3 * MS,
        "{other:?}"
    );
    end(&[a, b])
}

/// A task that halts for want of anything to do does not run.
pub fn halted() -> Result<(), String> {
    fresh();
    let me = Whose::Thread(task::KERNEL_TASK);
    let (start, before) = (clock_ns(), of(me)?.total());
    for _ in 0..5 {
        task::nap();
    }
    let (passed, ran) = (clock_ns() - start, of(me)?.total() - before);
    check!(ran < passed, "{ran} of {passed} ns");
    // The ticks that end the halts are far apart, so nearly all of it is waiting.
    check!(passed < 20 * MS || ran < passed / 2, "{ran} of {passed} ns");
    // And it counts again after.
    let before = of(me)?.total();
    let least = spin(MS);
    check!(of(me)?.total() - before + 1_000 >= least, "it stands still");
    Ok(())
}

/// A process has the time of every thread it had, also of those that are gone.
pub fn threads() -> Result<(), String> {
    fresh();
    let pid = fork()?;
    let (a, b) = (thread_of(pid)?, thread_of(pid)?);
    let mut sum = of(Whose::Process(pid))?.total();
    let mut upper = sum;
    let mut of_a = (0, 0);
    for slot in [pid, b, a] {
        of_a = run(slot, 2 * MS);
        sum += of_a.0;
        upper += of_a.1;
    }
    let whole = of(Whose::Process(pid))?;
    check!(within(whole.total(), (sum, upper)), "{whole:?} of {sum}");
    let one = of(Whose::Thread(a))?.total();
    check!(within(one, of_a), "a thread has {one}, not {of_a:?}");
    task::harness::finish(a, 0);
    check!(of(Whose::Process(pid))? == whole, "a thread ended");
    task::harness::simulate_tick();
    task::harness::switch_current(task::KERNEL_TASK);
    task::reclaim_pending();
    check!(
        task::harness::state(a).is_none(),
        "the thread is still there"
    );
    let after = of(Whose::Process(pid))?.total();
    check!(
        after + 1_000 >= whole.total(),
        "{after} of {whole:?} are left"
    );
    check!(cputime::spent(Whose::Thread(a)).is_none(), "it has a clock");
    check!(
        cputime::spent(Whose::Process(b)).is_none(),
        "a thread's pid"
    );
    end(&[pid, b])
}

/// A `struct rusage`'s two times in microseconds.
fn rusage(words: &[u64; 18]) -> (u64, u64) {
    (
        words[0] * 1_000_000 + words[1],
        words[2] * 1_000_000 + words[3],
    )
}

/// The time of a child is the parent's "children" time once it was waited for,
/// with that of the child's own children, and a `fork` inherits none of it.
pub fn children() -> Result<(), String> {
    const WAIT4: u64 = 61;
    const GETRUSAGE: u64 = 98;
    const TIMES: u64 = 100;
    const WAITID: u64 = 247;
    const WEXITED_KEEP: u64 = 4 | 0x0100_0000;
    const CHILDREN: u64 = u64::MAX;
    let zeroed = [0u64; 18];
    let usage = |who: u64| {
        let mut words = [u64::MAX; 18];
        let ret = sys(GETRUSAGE, [who, words.as_mut_ptr() as u64, 0, 0]);
        (ret == 0).then(|| (rusage(&words), words[4..] == zeroed[4..]))
    };
    fresh();
    let parent = fork()?;
    task::harness::switch_current(parent);
    let child = fork()?;
    task::harness::switch_current(child);
    let grandchild = fork()?;
    let (least, most) = run(grandchild, 12 * MS);
    task::harness::finish(grandchild, 0);
    check!(sys(WAIT4, [u64::MAX, 0, 0, 0]) == grandchild as u64, "wait");
    let ((user, system), rest) = usage(CHILDREN).ok_or("getrusage")?;
    check!(
        within((user + system) * 1_000, (least, most)) && rest,
        "{user} + {system} of {least}"
    );
    let last = spin(MS);
    let own = of(Whose::Process(child))?.total();
    task::harness::switch_current(parent);
    task::harness::finish(child, 0);
    check!(
        usage(CHILDREN) == Some(((0, 0), true)),
        "not waited for yet"
    );
    let mut words = [u64::MAX; 18];
    let at = words.as_mut_ptr() as u64;
    let ret = linux::dispatch_args5_for_test(WAITID, 1, child as u64, 0, WEXITED_KEEP, at);
    check!(ret == 0, "waitid: {ret:#x}");
    let kept = rusage(&words);
    check!(
        usage(CHILDREN) == Some(((0, 0), true)),
        "it was only looked at"
    );
    words = [u64::MAX; 18];
    check!(sys(WAIT4, [u64::MAX, 0, 0, at]) == child as u64, "wait4");
    let got = rusage(&words);
    check!(got == kept, "{got:?}, {kept:?} before");
    check!(
        (got.0 + got.1 + 2) * 1_000 >= least + own.max(last),
        "{got:?} of {least} and {own}"
    );
    check!(
        usage(CHILDREN) == Some((got, true)),
        "{:?}",
        usage(CHILDREN)
    );
    let mut tms = [u64::MAX; 4];
    sys(TIMES, [tms.as_mut_ptr() as u64, 0, 0, 0]);
    check!(
        tms[2] == got.0 / 10_000 && tms[3] == got.1 / 10_000 && tms[2] + tms[3] > 0,
        "times: {tms:?}, {got:?}"
    );
    let heir = fork()?;
    task::harness::switch_current(heir);
    check!(usage(CHILDREN) == Some(((0, 0), true)), "inherited");
    task::harness::switch_current(parent);
    task::harness::finish(heir, 0);
    check!(
        sys(WAIT4, [heir as u64, 0, 0, 0]) == heir as u64,
        "the heir"
    );
    end(&[parent])
}
