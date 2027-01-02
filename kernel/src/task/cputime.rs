//! Processor time: how long each task ran, and how much of that in the kernel.
//!
//! **Counting.** A CPU notes when it switched to its task, and what has passed
//! since is the task's when the CPU goes on to another ([`switched`]). Nothing is
//! sampled, so a task that runs for a tenth of every tick has a tenth. The
//! kernel's part is what the interrupts-off spans of the task's system calls
//! take (`latency::irqoff`), which are measured anyway; the rest is the
//! program's, an interrupt that came meanwhile with it. Both are in cycles and
//! made into nanoseconds when somebody asks.
//!
//! **Beside the ticks.** `Task::cpu_ticks` and the quota still count whole timer
//! ticks: the scheduler's guard and its stride live by them. Without a measured
//! cycle counter they are all there is, and a task's time is its ticks.
//!
//! **Whose it is.** A thread's time is its own until its slot is freed, and then
//! its process's (`cpustat::Gone`); a process's is its parent's "children" time
//! once the parent has collected it. Everything here runs under the kernel's
//! entry lock, so another CPU is in user mode or idle while one looks, and the
//! span that is open is this CPU's.

use core::sync::atomic::{AtomicU64, Ordering};

use super::{family, idle, oncpu, Task, MAX_TASKS, TASKS};
use crate::arch::{cpu, time};
use crate::latency::irqoff;

/// Nanoseconds of a timer tick.
const TICK_NS: u64 = 10_000_000;

/// Per slot, in cycles: how long its task ran up to its last switch away, and
/// how much of its time was the kernel's.
static RAN: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(0) }; MAX_TASKS];
static KERNEL: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(0) }; MAX_TASKS];
/// Per CPU: the cycle count when it switched to the task it runs (0: it has not
/// yet).
static SINCE: [AtomicU64; cpu::MAX_CPUS] = [const { AtomicU64::new(0) }; cpu::MAX_CPUS];

/// Time spent running, in nanoseconds.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Spent {
    /// In the program.
    pub user: u64,
    /// In the kernel, for it.
    pub system: u64,
}

impl Spent {
    pub fn total(self) -> u64 {
        self.user.saturating_add(self.system)
    }

    pub fn add(&mut self, other: Spent) {
        self.user = self.user.saturating_add(other.user);
        self.system = self.system.saturating_add(other.system);
    }

    /// As far as whole timer ticks tell.
    pub fn coarse(self) -> Spent {
        let whole = |ns: u64| ns / TICK_NS * TICK_NS;
        Spent {
            user: whole(self.user),
            system: whole(self.system),
        }
    }
}

/// This CPU goes on from task `prev` to another, or to the same again.
pub(super) fn switched(prev: usize) {
    let Some(since) = SINCE.get(cpu::id() as usize) else {
        return;
    };
    let now = time::cycles();
    let then = since.swap(now, Ordering::Relaxed);
    if then == 0 || idle::is_idle(prev) {
        return;
    }
    #[cfg(lazyos_tests)]
    if harness::frozen() {
        return;
    }
    if let Some(ran) = RAN.get(prev) {
        ran.fetch_add(passed(then, now), Ordering::Relaxed);
    }
}

/// Cycles from `then` to `now`; none should the count have gone back.
fn passed(then: u64, now: u64) -> u64 {
    let cycles = now.wrapping_sub(then);
    if cycles > i64::MAX as u64 {
        0
    } else {
        cycles
    }
}

/// A span of a system call of task `slot` has ended after `cycles`.
pub fn in_kernel(slot: usize, cycles: u64) {
    #[cfg(lazyos_tests)]
    if harness::frozen() {
        return;
    }
    if let Some(kernel) = KERNEL.get(slot) {
        kernel.fetch_add(cycles, Ordering::Relaxed);
    }
}

/// Run `halt`, which waits for an interrupt in the current task: nobody's time.
pub(super) fn halted<R>(halt: impl FnOnce() -> R) -> R {
    switched(super::current());
    if let Some(since) = SINCE.get(cpu::id() as usize) {
        since.store(0, Ordering::Relaxed);
    }
    let result = halt();
    // Another task may have come and gone meanwhile, and started the count.
    if let Some(since) = SINCE.get(cpu::id() as usize) {
        let now = time::cycles();
        let _ = since.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
    }
    result
}

/// `slot` is a new task's, which has not run yet.
pub(super) fn forget(slot: usize) {
    if let (Some(ran), Some(kernel)) = (RAN.get(slot), KERNEL.get(slot)) {
        ran.store(0, Ordering::Relaxed);
        kernel.store(0, Ordering::Relaxed);
    }
}

fn to_ns(cycles: u64, per_tick: u64) -> u64 {
    let ns = u128::from(cycles) * u128::from(TICK_NS) / u128::from(per_tick);
    u64::try_from(ns).unwrap_or(u64::MAX)
}

/// How long `task`, in `slot`, has run up to now.
pub(super) fn of_task(slot: usize, task: &Task) -> Spent {
    let per_tick = time::cycles_per_tick();
    if per_tick == 0 {
        let user = task.guard.user_ticks().min(task.cpu_ticks);
        return Spent {
            user: user.saturating_mul(TICK_NS),
            system: (task.cpu_ticks - user).saturating_mul(TICK_NS),
        };
    }
    let mut ran = RAN[slot].load(Ordering::Relaxed);
    let mut kernel = KERNEL[slot].load(Ordering::Relaxed);
    #[cfg(lazyos_tests)]
    if harness::frozen() {
        return harness::fixed(ran, kernel, per_tick);
    }
    if let Some(since) = oncpu::cpu_of(slot).and_then(|cpu| SINCE.get(cpu)) {
        let since = since.load(Ordering::Relaxed);
        if since != 0 {
            ran = ran.saturating_add(passed(since, time::cycles()));
        }
    }
    if slot == super::current() {
        kernel = kernel.saturating_add(irqoff::open_cycles());
    }
    // The spans lie within the runs, give or take the cycles between two reads
    // of the count.
    let kernel = kernel.min(ran);
    Spent {
        user: to_ns(ran - kernel, per_tick),
        system: to_ns(kernel, per_tick),
    }
}

/// How long all threads of process `pid` have run, those that are gone too.
pub(super) fn of_process(tasks: &[Option<Task>; MAX_TASKS], pid: usize) -> Spent {
    let mut spent = tasks[pid]
        .as_ref()
        .map_or(Spent::default(), |leader| leader.linux.gone.spent);
    for slot in family::members(tasks, pid) {
        if let Some(task) = tasks[slot].as_ref() {
            spent.add(of_task(slot, task));
        }
    }
    spent
}

/// The time `slot`, whose task is about to go, hands over. It has none after.
pub(super) fn take(slot: usize, task: &Task) -> Spent {
    let spent = of_task(slot, task);
    forget(slot);
    spent
}

/// Everything process `pid` and the children it collected ran for.
fn with_children(tasks: &[Option<Task>; MAX_TASKS], pid: usize) -> Spent {
    let mut spent = of_process(tasks, pid);
    if let Some(leader) = tasks[pid].as_ref() {
        spent.add(leader.linux.children);
    }
    spent
}

/// What the finished child `pid` leaves to who waits for it.
pub(super) fn of_child(pid: usize) -> Spent {
    with_children(&TASKS.lock(), pid)
}

/// Thread `me` collects the finished child `pid`, whose slot is still its own: the
/// time is added to that of the process's children.
pub(super) fn collect(tasks: &mut [Option<Task>; MAX_TASKS], me: usize, pid: usize) {
    let spent = with_children(tasks, pid);
    let parent = family::leader_of(tasks, me);
    if let Some(parent) = tasks[parent].as_mut() {
        parent.linux.children.add(spent);
    }
}

/// What the children ran for that the caller's process has collected, and theirs.
pub fn of_children() -> Spent {
    let tasks = TASKS.lock();
    let leader = family::leader_of(&tasks, super::current());
    tasks[leader]
        .as_ref()
        .map_or(Spent::default(), |leader| leader.linux.children)
}

/// Whose time a clock shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Whose {
    Process(usize),
    /// A thread, named by its slot.
    Thread(usize),
}

/// What `whose` ran for; `None` when there is no such process or thread.
pub fn spent(whose: Whose) -> Option<Spent> {
    let tasks = TASKS.lock();
    match whose {
        Whose::Process(pid) => {
            let leads = |task: &Task| task.linux.tgid == 0;
            let process = tasks.get(pid)?.as_ref().is_some_and(leads);
            process.then(|| of_process(&tasks, pid))
        }
        Whose::Thread(slot) => {
            let task = tasks.get(slot)?.as_ref()?;
            Some(of_task(slot, task))
        }
    }
}

/// What the suites set.
#[cfg(lazyos_tests)]
pub mod harness {
    use core::sync::atomic::{AtomicBool, Ordering};

    use super::{time, to_ns, Spent, KERNEL, RAN};

    static FROZEN: AtomicBool = AtomicBool::new(false);

    /// Whether the time stands still ([`set_ticks`]).
    pub(super) fn frozen() -> bool {
        FROZEN.load(Ordering::Relaxed)
    }

    pub(super) fn fixed(ran: u64, kernel: u64, per_tick: u64) -> Spent {
        Spent {
            user: to_ns(ran.saturating_sub(kernel), per_tick),
            system: to_ns(kernel, per_tick),
        }
    }

    /// Let the task in `slot` have run for `ticks` timer ticks, all in the program.
    /// Nobody's time goes on until [`reset`].
    pub fn set_ticks(slot: usize, ticks: u64) {
        FROZEN.store(true, Ordering::Relaxed);
        RAN[slot].store(ticks * time::cycles_per_tick(), Ordering::Relaxed);
        KERNEL[slot].store(0, Ordering::Relaxed);
    }

    /// Nobody has run yet, and time goes on.
    pub fn reset() {
        (0..RAN.len()).for_each(super::forget);
        FROZEN.store(false, Ordering::Relaxed);
    }
}
