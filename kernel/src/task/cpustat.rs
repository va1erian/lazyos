//! `PERF:CPU`: which processes use the CPU (issue #861).
//!
//! Every [`PERIOD_TICKS`] the multiplexer loop adds up, per process (thread
//! group), the ticks its threads were charged since the last look. When any
//! process is over [`BUSY_PERCENT`], the top [`TOP`] are printed with the
//! user/kernel split of their ticks, their class and their demotions, so a
//! freeze report says who was busy and in which half of the system.
//!
//! A thread's ticks leave the table with the thread when it is reaped, so a
//! process that spawns and ends threads would look idle (its sum shrinks). A
//! reaped thread's ticks are therefore kept on the process's leader ([`Gone`]),
//! and every sum includes them: this one, `PROC:EXIT`'s and the CPU time in
//! `/proc/<pid>/stat`.

use spin::Mutex;

use super::cputime::{self, Spent};
use super::{linuxstate, PriorityClass, Task, TASKS};
use crate::mem::AddressSpace;

/// Ticks between two looks (5 s).
const PERIOD_TICKS: u64 = 500;
/// A process above this share of the CPU makes the sample print.
const BUSY_PERCENT: u64 = 20;
/// Processes printed.
const TOP: usize = 5;
/// Processes tracked; the rest of a very crowded machine is not counted.
const PROCESSES: usize = 96;

/// Lines per ten seconds, all processes together.
static BUDGET: tracefmt::Budget = tracefmt::Budget::new(15, 1000);

/// One process's totals at a look.
#[derive(Clone, Copy)]
struct Usage {
    tgid: usize,
    comm: [u8; 16],
    ticks: u64,
    user: u64,
    class: PriorityClass,
    demotions: u64,
}

struct State {
    at: u64,
    previous: [Option<Usage>; PROCESSES],
    /// `PERF:BLOCKED`'s table (`blocksample`), kept under this lock.
    #[cfg(lazyos_perf)]
    blocked: super::blocksample::Table,
}

static STATE: Mutex<State> = Mutex::new(State {
    at: 0,
    previous: [None; PROCESSES],
    #[cfg(lazyos_perf)]
    blocked: super::blocksample::Table::EMPTY,
});

/// CPU time a process keeps of threads whose slots are gone or that died in an
/// earlier image of it. Kept on the leader, whose slot outlives them all.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Gone {
    pub ticks: u64,
    pub user: u64,
    /// The same time, exactly.
    pub spent: Spent,
}

impl Gone {
    fn add(&mut self, slot: usize, task: &Task) {
        self.spent.add(cputime::take(slot, task));
        self.ticks = self.ticks.saturating_add(task.cpu_ticks);
        self.user = self.user.saturating_add(task.guard.user_ticks());
    }
}

/// A finished thread (`dead`) has just been taken out of `slot`: its process
/// keeps its ticks. A leader in another address space is another process's, in
/// a slot used again (an `execve` has taken them over itself, [`exec`]).
pub(super) fn retire(tasks: &mut [Option<Task>; super::MAX_TASKS], slot: usize, dead: &Task) {
    let leader = tasks[dead.linux.tgid].as_mut();
    if let Some(leader) = leader.filter(|leader| {
        dead.linux.tgid != 0 && leader.linux.tgid == 0 && leader.aspace == dead.aspace
    }) {
        leader.linux.gone.add(slot, dead);
    }
}

/// Process `pid` leaves address space `old` for a new image: it takes over the
/// ticks of the finished threads that stay there until they are reclaimed.
pub(super) fn exec(tasks: &mut [Option<Task>; super::MAX_TASKS], pid: usize, old: AddressSpace) {
    let mut gone = Gone::default();
    for (slot, task) in tasks.iter_mut().enumerate() {
        let Some(task) = task else {
            continue;
        };
        if task.linux.tgid == pid && task.aspace == old && task.state == super::TaskState::Done {
            gone.add(slot, task);
            task.cpu_ticks = 0;
            task.guard.user_ticks = 0;
        }
    }
    if let Some(leader) = tasks[pid].as_mut() {
        leader.linux.gone.spent.add(gone.spent);
        leader.linux.gone.ticks = leader.linux.gone.ticks.saturating_add(gone.ticks);
        leader.linux.gone.user = leader.linux.gone.user.saturating_add(gone.user);
    }
}

/// Look, and print if a process is busy. Task context, interrupts off.
pub fn sample() {
    sample_at(super::ticks());
}

/// `PERF:BLOCKED`'s look (`blocksample`): its table is this module's state, taken before the task
/// table as `sample_at` does; the report is printed once both are released.
#[cfg(lazyos_perf)]
pub fn sample_blocked() {
    let period = crate::arch::irq::without(|| {
        let mut state = STATE.lock();
        let tasks = TASKS.lock();
        super::blocksample::sample(&mut state.blocked, &tasks)
    });
    if let Some(period) = period {
        super::blocksample::report(period);
    }
}

fn sample_at(now: u64) {
    let mut top = [None::<(u64, Usage, u64)>; TOP];
    let busy = crate::arch::irq::without(|| {
        let mut state = STATE.lock();
        if now.wrapping_sub(state.at) < PERIOD_TICKS {
            return false;
        }
        let elapsed = now.wrapping_sub(state.at);
        let first = state.at == 0;
        state.at = now;
        let current = totals();
        let mut busy = false;
        if !first {
            for usage in current.iter().flatten() {
                // A process not seen at the last look began since: all its
                // ticks are this period's.
                let before = state
                    .previous
                    .iter()
                    .flatten()
                    .find(|p| p.tgid == usage.tgid)
                    .map_or((0, 0), |p| (p.ticks, p.user));
                let delta = usage.ticks.saturating_sub(before.0);
                let user = usage.user.saturating_sub(before.1);
                // A process first seen after the table overflowed brings its
                // whole life: never more than the CPU there is.
                let percent = (delta * 100 / elapsed).min(100);
                if percent >= BUSY_PERCENT {
                    busy = true;
                }
                insert(&mut top, percent, *usage, user * 100 / elapsed);
            }
        }
        state.previous = current;
        busy
    });
    if !busy {
        return;
    }
    for (percent, usage, user) in top.iter().flatten() {
        match BUDGET.charge(now) {
            tracefmt::Charge::Deny => continue,
            tracefmt::Charge::AllowAfter(n) => {
                crate::trace::line!(tracefmt::Channel::Perf, "CPU_SUPPRESSED n={n}")
            }
            tracefmt::Charge::Allow => {}
        }
        print(*percent, usage, *user);
    }
}

/// Keep the [`TOP`] highest percentages, highest first.
fn insert(top: &mut [Option<(u64, Usage, u64)>; TOP], percent: u64, usage: Usage, user: u64) {
    if percent == 0 {
        return;
    }
    let mut candidate = Some((percent, usage, user));
    for place in top.iter_mut() {
        match (&candidate, &*place) {
            (Some((p, _, _)), Some((q, _, _))) if p > q => core::mem::swap(place, &mut candidate),
            (Some(_), None) => {
                *place = candidate.take();
                return;
            }
            _ => {}
        }
    }
}

/// Totals per process over the whole table (kernel task excluded), reaped
/// threads included.
fn totals() -> [Option<Usage>; PROCESSES] {
    let tasks = TASKS.lock();
    let mut out = [None::<Usage>; PROCESSES];
    for (slot, entry) in tasks.iter().enumerate().skip(1) {
        let Some(task) = entry else {
            continue;
        };
        let tgid = match task.linux.tgid {
            0 => slot,
            leader => leader,
        };
        let at = out
            .iter()
            .position(|u| u.is_some_and(|u| u.tgid == tgid))
            .or_else(|| out.iter().position(Option::is_none));
        let Some(at) = at else {
            continue;
        };
        let usage = out[at].get_or_insert(Usage {
            tgid,
            comm: linuxstate::comm_of(task).0,
            ticks: 0,
            user: 0,
            class: task.guard.home(task.class),
            demotions: 0,
        });
        usage.ticks = usage.ticks.saturating_add(task.cpu_ticks);
        usage.user = usage.user.saturating_add(task.guard.user_ticks());
        usage.demotions += u64::from(task.guard.demotions());
        let home = task.guard.home(task.class);
        if home.default_weight() > usage.class.default_weight() {
            usage.class = home;
        }
        // The leader names the process and has the time of its ended threads.
        if slot == tgid {
            usage.ticks = usage.ticks.saturating_add(task.linux.gone.ticks);
            usage.user = usage.user.saturating_add(task.linux.gone.user);
            usage.comm = linuxstate::comm_of(task).0;
        }
    }
    out
}

fn print(percent: u64, usage: &Usage, user: u64) {
    let len = usage.comm.iter().position(|&b| b == 0).unwrap_or(16);
    let comm = core::str::from_utf8(&usage.comm[..len]).unwrap_or("?");
    crate::trace::line!(
        tracefmt::Channel::Perf,
        "CPU tgid={} pct={} user={} kernel={} class={} demotions={} comm={}",
        usage.tgid,
        percent,
        user.min(percent),
        percent.saturating_sub(user),
        usage.class.label(),
        usage.demotions,
        comm
    );
}

/// Forget the previous look and the line budget (the kernel suite).
#[cfg(lazyos_tests)]
pub fn reset_for_test() {
    crate::arch::irq::without(|| {
        let mut state = STATE.lock();
        state.at = 0;
        state.previous = [None; PROCESSES];
    });
    BUDGET.reset();
}

/// [`sample`] at a chosen tick (the suite).
#[cfg(lazyos_tests)]
pub fn sample_at_for_test(now: u64) {
    sample_at(now);
}

/// Table slots this module can track (the suite).
#[cfg(lazyos_tests)]
pub const CAPACITY: usize = PROCESSES;

/// Ticks kept for reaped threads of process `tgid` (the suite).
#[cfg(lazyos_tests)]
pub fn retired_for_test(tgid: usize) -> u64 {
    let tasks = TASKS.lock();
    tasks[tgid].as_ref().map_or(0, |task| task.linux.gone.ticks)
}
