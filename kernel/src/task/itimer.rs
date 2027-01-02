//! Interval timers and POSIX timers (issue #535, gap 3): `setitimer`
//! (`ITIMER_REAL`, `ITIMER_VIRTUAL`, `ITIMER_PROF`), `alarm` and
//! `timer_create`; the syscall ABI is `process::linux::timers`.
//!
//! **Where time comes from.** Wall-clock style timers (`ITIMER_REAL`, every
//! POSIX timer) hold an absolute deadline on the monotonic clock, ordered in
//! an indexed min-heap (the same [`TimerQueue`] the sleeping tasks use, keyed
//! by timer index instead of task slot). The earliest deadline is mirrored in
//! [`NEXT_DEADLINE`], which the one-shot deadline timer
//! (`arch::event_timer`, via `sched::next_event`) folds in, so a timer fires
//! at its instant when the APIC timer exists and at the next 10 ms tick when
//! it does not. Nothing polls: with no timer armed the scheduler pays one
//! relaxed atomic load (and does not read the clock).
//!
//! A timer on a CPU-time clock ([`Clock::Process`], [`Clock::Thread`]) holds the
//! time of that clock it expires at. What the clock shows is compared at the
//! ticks that find the process running, or its system call, so the timer is never
//! early, and late by a tick of running; a program that always sleeps when the tick
//! comes can put it off (as on Linux).
//!
//! The other CPU-time timers (`ITIMER_VIRTUAL`, `ITIMER_PROF`) are driven by the
//! scheduler's tick accounting, so they are approximations: each timer tick
//! is booked, whole, to the task it interrupted, and `ITIMER_VIRTUAL` counts
//! the ticks that landed in ring 3 while `ITIMER_PROF` counts every tick
//! charged to the process (user and system). Syscalls run with interrupts
//! off, so a tick almost always lands in ring 3 or in a wait: system time is
//! folded into the next tick (the catch-up periods of issue #344) and the
//! two timers advance nearly alike (`ITIMER_PROF` ~ `ITIMER_VIRTUAL`). A
//! process's threads add up, like Linux's.
//!
//! **Firing context.** Expiry runs at a scheduler entry or the deadline
//! interrupt *before* the task table is locked (`fire_due`): it pops the due
//! timers under [`TABLE`], drops that lock, then queues each signal through
//! the signal layer like any other sender, which interrupts a blocking
//! syscall (`EINTR`, or `SA_RESTART`) exactly as `kill` does. Nothing in the
//! path allocates.
//!
//! **Setting the clock.** Every `CLOCK_REALTIME` timer is converted to a
//! monotonic deadline when armed. When the wall clock is set, those that were
//! armed for a time of it move with it ([`clock_stepped`]).
//!
//! **Approximations.** `overrun` counts the expirations that did not get a
//! signal of their own (one was still pending, or periods passed unserved)
//! since the last signal was sent; the `si_overrun` of a signal already
//! queued is not updated. A timer that repeats faster than every [`MIN_INTERVAL_NS`]
//! (privileged) or [`MIN_INTERVAL_UNPRIVILEGED_NS`] is only looked at so often,
//! and the periods in between are overruns. `SIGEV_THREAD` is
//! user space's (musl builds it on `SIGEV_THREAD_ID` and `rt_sigtimedwait`,
//! which this kernel does not have).
//!
//! **Flooding.** An expiry whose signal is already pending for its target, or
//! ignored, only re-arms and counts an overrun: no table walk, no wakeup. Each
//! user is capped at [`MAX_POSIX_PER_UID`] POSIX timers (unless privileged or root)
//! and expires once in 1 ms at most, unprivileged, so an unprivileged program
//! can cost the interrupt path a bounded amount. The interval timers have a
//! pool of their own ([`INTERVAL_POOL`]) and cannot be starved by
//! `timer_create`.
//!
//! **Ownership.** A timer belongs to a process (its address space, the key
//! the signal layer uses) and dies with it: `fork` gives the child none,
//! `execve` keeps the three interval timers and deletes POSIX timers (as
//! Linux does), and the last thread's exit deletes the rest. Lock order:
//! task table, then [`TABLE`]; the signal layer is never called with
//! [`TABLE`] held.

use core::sync::atomic::Ordering;

use super::signal;
use super::MAX_TASKS;
use crate::mem::AddressSpace;

/// Slots for the three interval timers of every process that can exist (a
/// process holds at least one task): `alarm` and `setitimer` never fail for
/// want of room, whatever POSIX timers do to the other pool.
pub const INTERVAL_POOL: usize = 3 * MAX_TASKS;
/// Slots for `timer_create` timers, system-wide.
pub const POSIX_POOL: usize = 1024;
/// Every timer slot; also the capacity of the expiry heap.
pub const MAX_TIMERS: usize = INTERVAL_POOL + POSIX_POOL;
/// POSIX timers one process may own (`RLIMIT_SIGPENDING` stands in on Linux).
pub const MAX_POSIX_PER_PROCESS: usize = 64;
/// POSIX timers one user may own across all its processes, unless it is root or
/// holds `CAP_SYS_ADMIN`: a user cannot take the whole pool by forking.
pub const MAX_POSIX_PER_UID: usize = 128;
/// Shortest repeat interval of a privileged caller (nanoseconds). A shorter
/// one would turn into an interrupt storm; Linux rounds up to its clock
/// resolution too.
pub const MIN_INTERVAL_NS: u64 = 100_000;
/// Shortest repeat interval of everyone else: with the per-user cap it bounds
/// what an unprivileged program can make the interrupt path do.
pub const MIN_INTERVAL_UNPRIVILEGED_NS: u64 = 1_000_000;

/// Who arms a timer: the identity its quota and its interval floor follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caller {
    /// Who pays (`credentials::payer_of`); uid 0 has no per-user cap.
    pub uid: u32,
    /// Holds `CAP_SYS_ADMIN`: no per-user cap, the short interval floor.
    pub privileged: bool,
}

impl Caller {
    /// The kernel itself (the test suites).
    #[allow(dead_code)] // test hook
    pub const KERNEL: Caller = Caller {
        uid: 0,
        privileged: true,
    };

    fn min_interval_ns(self) -> u64 {
        if self.privileged {
            MIN_INTERVAL_NS
        } else {
            MIN_INTERVAL_UNPRIVILEGED_NS
        }
    }
}

/// Which timer a process-level slot is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `ITIMER_REAL`: wall time, `SIGALRM`.
    Real,
    /// `ITIMER_VIRTUAL`: user CPU time, `SIGVTALRM`.
    Virtual,
    /// `ITIMER_PROF`: user and system CPU time, `SIGPROF`.
    Prof,
    /// A `timer_create` timer.
    Posix,
}

impl Kind {
    fn is_cpu(self) -> bool {
        matches!(self, Kind::Virtual | Kind::Prof)
    }
}

/// The clock a timer runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    /// `CLOCK_REALTIME`; its instants are kept as those of the monotonic clock.
    Wall,
    Monotonic,
    /// The CPU time of the timer's own process.
    Process,
    /// That of one of its threads: the slot, and what tells the thread from a later
    /// one there (`signal::thread_generation`).
    Thread {
        slot: usize,
        generation: u64,
    },
}

impl Clock {
    fn is_cpu(self) -> bool {
        matches!(self, Clock::Process | Clock::Thread { .. })
    }
}

/// When `timer_settime` lets a timer expire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    /// Not at all: it is disarmed.
    Never,
    /// At this instant of its clock.
    At(u64),
    /// At this monotonic instant as long as nobody sets the wall clock, and always
    /// at the wall time that it is now. Negative when that was before the boot.
    AtWall(i128),
}

/// What a POSIX timer does on expiry (`sigev_notify`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notify {
    /// `SIGEV_NONE`: the timer only counts.
    None,
    /// `SIGEV_SIGNAL`: the signal goes to the process.
    Process,
    /// `SIGEV_THREAD_ID`: the signal goes to this thread alone. The slot is
    /// the thread id; the generation (`signal::thread_generation`) tells it
    /// from a later task that was given the same slot.
    Thread { slot: usize, generation: u64 },
}

/// The remaining time and interval of a timer, in nanoseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub remaining_ns: u64,
    pub interval_ns: u64,
}

/// Why a timer call failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The table or the process's quota is full (`EAGAIN`).
    NoSpace,
    /// No such timer id (`EINVAL`).
    NoSuchTimer,
}

/// Make the deadline timer notice a new earliest deadline.
fn changed() {
    super::schedule::itimer_changed();
}

/// `setitimer`/`alarm`: set process `aspace`'s interval timer `kind` to expire
/// in `value_ns` (zero disarms) and then every `interval_ns`, as thread
/// `owner`. Returns what the timer held before.
pub fn set_interval(
    aspace: AddressSpace,
    owner: usize,
    caller: Caller,
    kind: Kind,
    now_ns: u64,
    value_ns: u64,
    interval_ns: u64,
) -> Result<Reading, Error> {
    let old = with_table(|table| -> Result<Reading, Error> {
        let existing = table.find(aspace, kind, 0);
        let old = existing.map_or(Reading::default(), |i| table.timers[i].reading(now_ns));
        if value_ns == 0 {
            if let Some(index) = existing {
                table.free(index);
            }
            return Ok(old);
        }
        let index = match existing {
            Some(index) => index,
            None => table.alloc(Timer {
                kind,
                aspace,
                owner,
                signo: match kind {
                    Kind::Real => signal::SIGALRM,
                    Kind::Virtual => signal::SIGVTALRM,
                    _ => signal::SIGPROF,
                },
                notify: Notify::Process,
                ..Timer::EMPTY
            })?,
        };
        let timer = &mut table.timers[index];
        timer.owner = owner;
        timer.uid = caller.uid;
        timer.min_interval_ns = caller.min_interval_ns();
        table.arm(
            index,
            i128::from(now_ns) + i128::from(value_ns),
            value_ns,
            interval_ns,
        );
        Ok(old)
    })?;
    changed();
    Ok(old)
}

/// `getitimer`: the remaining time and interval of `kind` (zeros when unset).
pub fn get_interval(aspace: AddressSpace, kind: Kind, now_ns: u64) -> Reading {
    with_table(|table| {
        table
            .find(aspace, kind, 0)
            .map_or(Reading::default(), |i| table.timers[i].reading(now_ns))
    })
}

/// Delete every timer of process `aspace` (the last thread left, or its
/// address space is freed).
pub fn forget(aspace: AddressSpace) {
    if IN_USE.load(Ordering::Relaxed) == 0 {
        return;
    }
    with_table(|table| {
        for index in 0..MAX_TIMERS {
            if table.timers[index].used && table.timers[index].aspace == aspace {
                table.free(index);
            }
        }
    });
}

/// `execve` moved a process from address space `old` to `new`: the interval
/// timers carry over, POSIX timers are deleted (POSIX.1: `exec` removes
/// them).
pub fn exec(old: AddressSpace, new: AddressSpace) {
    if IN_USE.load(Ordering::Relaxed) == 0 {
        return;
    }
    with_table(|table| {
        for index in 0..MAX_TIMERS {
            let timer = table.timers[index];
            if !timer.used || timer.aspace != old {
                continue;
            }
            if timer.kind == Kind::Posix {
                table.free(index);
            } else {
                table.timers[index].aspace = new;
            }
        }
    });
    // The new address space has no signal state yet, and a timer's signal is
    // queued from an interrupt that must not allocate it.
    signal::ensure_process(new);
}

/// The wall clock was put forward by `step_ns` (back, if negative).
pub fn clock_stepped(step_ns: i128) {
    if IN_USE.load(Ordering::Relaxed) == 0 {
        return;
    }
    with_table(|table| table.step_wall(step_ns));
    changed();
}

mod fire;
mod posix;
mod table;
pub use fire::{charge_clocks, charge_cpu, fire_due_now, live_thread};
pub use posix::{clock_of, create, delete, gettime, overrun, settime};
#[allow(unused_imports)] // the suites count with the last two
pub use table::{clock_timers_armed, cpu_timers_armed, fired_total, in_use, next_deadline};
use table::{with_table, Table, Timer, FIRED, IN_USE};

#[cfg(lazyos_tests)]
mod hooks;
#[cfg(lazyos_tests)]
pub use hooks::{check_for_test, fire_due, reset_for_test};
