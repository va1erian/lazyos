//! The timer table: every timer, the queue the clock timers expire from, and the
//! counts the tick path asks first.

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use spin::Mutex;

use super::{Clock, Error, Kind, Notify, Reading};
use super::{INTERVAL_POOL, MAX_TIMERS, MIN_INTERVAL_NS};
use crate::mem::AddressSpace;
use crate::task::timerq::TimerQueue;

/// One timer. Its instants are on its own clock ([`Clock`]).
#[derive(Clone, Copy)]
pub(super) struct Timer {
    pub used: bool,
    pub armed: bool,
    pub kind: Kind,
    pub aspace: AddressSpace,
    /// POSIX timer id, unique inside the process.
    pub id: i32,
    pub notify: Notify,
    pub signo: u8,
    /// `sigev_value`, returned in `si_value`.
    pub value: u64,
    pub clock: Clock,
    /// Armed for a time of the wall clock: it moves when that is set.
    pub on_wall: bool,
    pub interval_ns: u64,
    /// The next expiry (`Real`, `Posix`).
    /// A wall time before the boot is negative, so that it keeps the phase of a
    /// timer that repeats.
    pub deadline_ns: i128,
    /// CPU time left (`Virtual`, `Prof`).
    pub remaining_ns: u64,
    /// Expirations since the last signal was sent that got none of their
    /// own because it was still pending or ignored.
    pub overrun: u32,
    /// The overrun count the last signal sent carried (periods that passed
    /// unserved before it): `timer_getoverrun` is this plus `overrun`.
    pub overrun_last: u32,
    /// The owner's user id, for the per-user quota.
    pub uid: u32,
    /// The least time between two expiries that are acted on
    /// (`Caller::min_interval_ns`).
    pub min_interval_ns: u64,
    /// The thread that created the timer: the preferred signal target.
    pub owner: usize,
}

impl Timer {
    pub const EMPTY: Timer = Timer {
        used: false,
        armed: false,
        kind: Kind::Real,
        aspace: AddressSpace::NONE,
        id: 0,
        notify: Notify::Process,
        signo: 0,
        value: 0,
        clock: Clock::Monotonic,
        on_wall: false,
        interval_ns: 0,
        deadline_ns: 0,
        remaining_ns: 0,
        overrun: 0,
        overrun_last: 0,
        uid: 0,
        min_interval_ns: MIN_INTERVAL_NS,
        owner: 0,
    };

    /// How far it is past its deadline at `now` of its clock.
    pub fn late(&self, now: u64) -> Option<u64> {
        let late = i128::from(now) - self.deadline_ns;
        (late >= 0).then(|| u64::try_from(late).unwrap_or(u64::MAX))
    }

    /// The deadline as far as the clock can show it.
    pub fn due(&self) -> u64 {
        u64::try_from(self.deadline_ns.max(0)).unwrap_or(u64::MAX)
    }

    /// What it says at `now` of its clock.
    pub fn reading(&self, now: u64) -> Reading {
        let remaining_ns = match (self.armed, self.kind.is_cpu()) {
            (false, _) => 0,
            (true, true) => self.remaining_ns,
            // A timer that is due but not yet fired still has time left:
            // report the smallest nonzero value so it reads as armed.
            // One that repeats is at its next period already.
            (true, false) => match self.late(now) {
                Some(late) => self.interval_ns - late.checked_rem(self.interval_ns).unwrap_or(0),
                None => self.due().saturating_sub(now),
            }
            .max(1),
        };
        Reading {
            remaining_ns,
            interval_ns: self.interval_ns,
        }
    }
}

/// Every timer, the queue they wait in, and how many run on processor time.
pub(super) struct Table {
    pub timers: [Timer; MAX_TIMERS],
    /// Expiry order of the wall-clock timers (key: timer index).
    pub queue: TimerQueue<MAX_TIMERS>,
    /// Armed `ITIMER_VIRTUAL` and `ITIMER_PROF` timers.
    pub cpu_armed: usize,
    /// Armed timers on a CPU-time clock.
    pub clocks_armed: usize,
}

static TABLE: Mutex<Table> = Mutex::new(Table {
    timers: [Timer::EMPTY; MAX_TIMERS],
    queue: TimerQueue::new(),
    cpu_armed: 0,
    clocks_armed: 0,
});

/// The earliest wall-clock deadline (`u64::MAX` when none), readable without
/// the lock by the scheduler's hot paths.
static NEXT_DEADLINE: AtomicU64 = AtomicU64::new(u64::MAX);
/// `Table::cpu_armed` and `Table::clocks_armed`, for the tick path's fast exit.
static CPU_ARMED: AtomicUsize = AtomicUsize::new(0);
static CLOCKS_ARMED: AtomicUsize = AtomicUsize::new(0);
/// Signals the timers have sent since boot (the test suites count with it).
pub(super) static FIRED: AtomicU64 = AtomicU64::new(0);
/// Timers in use, so exit paths skip the table scan when there are none.
pub(super) static IN_USE: AtomicUsize = AtomicUsize::new(0);

/// Run `f` on the table with interrupts off (the lock is taken from
/// interrupt context too).
pub(super) fn with_table<R>(f: impl FnOnce(&mut Table) -> R) -> R {
    crate::arch::irq::without(|| {
        let mut table = TABLE.lock();
        let result = f(&mut table);
        NEXT_DEADLINE.store(
            table
                .queue
                .peek()
                .map_or(u64::MAX, |(deadline, _)| deadline),
            Ordering::Relaxed,
        );
        CPU_ARMED.store(table.cpu_armed, Ordering::Relaxed);
        CLOCKS_ARMED.store(table.clocks_armed, Ordering::Relaxed);
        result
    })
}

/// The earliest armed wall-clock deadline, for the one-shot deadline timer.
pub fn next_deadline() -> Option<u64> {
    match NEXT_DEADLINE.load(Ordering::Relaxed) {
        u64::MAX => None,
        deadline => Some(deadline),
    }
}

/// Timer signals sent since boot.
#[allow(dead_code)] // test hook
pub fn fired_total() -> u64 {
    FIRED.load(Ordering::Relaxed)
}

/// Armed CPU-time timers (the tick path's cheap pre-check).
pub fn cpu_timers_armed() -> usize {
    CPU_ARMED.load(Ordering::Relaxed)
}

/// Armed timers on a CPU-time clock (likewise).
pub fn clock_timers_armed() -> usize {
    CLOCKS_ARMED.load(Ordering::Relaxed)
}

/// Timers in use (the test suites' leak check).
#[allow(dead_code)] // test hook
pub fn in_use() -> usize {
    IN_USE.load(Ordering::Relaxed)
}

impl Table {
    /// The slots `kind` lives in: interval timers and POSIX timers have a
    /// pool each.
    fn pool(kind: Kind) -> core::ops::Range<usize> {
        if kind == Kind::Posix {
            INTERVAL_POOL..MAX_TIMERS
        } else {
            0..INTERVAL_POOL
        }
    }

    pub fn find(&self, aspace: AddressSpace, kind: Kind, id: i32) -> Option<usize> {
        let pool = Self::pool(kind);
        let start = pool.start;
        self.timers[pool]
            .iter()
            .position(|timer| {
                timer.used
                    && timer.aspace == aspace
                    && timer.kind == kind
                    && (kind != Kind::Posix || timer.id == id)
            })
            .map(|at| at + start)
    }

    pub fn alloc(&mut self, timer: Timer) -> Result<usize, Error> {
        let pool = Self::pool(timer.kind);
        let start = pool.start;
        let index = self.timers[pool]
            .iter()
            .position(|timer| !timer.used)
            .ok_or(Error::NoSpace)?
            + start;
        self.timers[index] = Timer {
            used: true,
            ..timer
        };
        IN_USE.fetch_add(1, Ordering::Relaxed);
        Ok(index)
    }

    pub fn free(&mut self, index: usize) {
        self.disarm(index);
        if self.timers[index].used {
            self.timers[index] = Timer::EMPTY;
            IN_USE.fetch_sub(1, Ordering::Relaxed);
        }
    }

    pub fn disarm(&mut self, index: usize) {
        let timer = &mut self.timers[index];
        if timer.armed && timer.kind.is_cpu() {
            self.cpu_armed -= 1;
        } else if timer.armed && timer.clock.is_cpu() {
            self.clocks_armed -= 1;
        }
        timer.armed = false;
        timer.remaining_ns = 0;
        self.queue.cancel(index);
    }

    /// Arm timer `index` to expire after `value_ns` of processor time
    /// (`Virtual`, `Prof`) or at `deadline_ns` of its clock.
    pub fn arm(&mut self, index: usize, deadline_ns: i128, value_ns: u64, interval_ns: u64) {
        self.disarm(index);
        let timer = &mut self.timers[index];
        timer.interval_ns = interval_ns;
        timer.armed = true;
        timer.overrun = 0;
        timer.overrun_last = 0;
        if timer.kind.is_cpu() {
            timer.remaining_ns = value_ns.max(1);
            self.cpu_armed += 1;
            return;
        }
        timer.deadline_ns = deadline_ns;
        if timer.clock.is_cpu() {
            self.clocks_armed += 1;
        } else {
            let due = timer.due();
            self.queue.arm(index, due);
        }
    }

    /// The wall clock was put forward by `step_ns`: what is armed for a time of it
    /// expires that much earlier.
    pub fn step_wall(&mut self, step_ns: i128) {
        for index in INTERVAL_POOL..MAX_TIMERS {
            let timer = &mut self.timers[index];
            if !(timer.used && timer.armed && timer.on_wall) {
                continue;
            }
            timer.deadline_ns -= step_ns;
            let due = timer.due();
            self.queue.arm(index, due);
        }
    }
}
