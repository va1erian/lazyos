//! The deadline timer's overrun limit (`preempt`'s notes): a program that
//! holds buffer copies is not taken at its deadline, so one that spins in
//! its code with no call is watched for [`OVERRUN_PERIODS`], then its only
//! thread ended or, one of several, taken. Split from `preempt.rs` by
//! responsibility; every word here is the timer's Worker's alone, or an
//! atomic the suite reads.

use super::super::{threads, time};
use super::{slot_of, take, wait_unless, wait_unless_for, BELL, GRACE_NS, USER};
use crate::task::MAX_TASKS;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use tracefmt::Channel;

/// The program the timer found overdue and pinned (it holds copies), the
/// bell's value then, and when (host nanoseconds): the start of its
/// overrun, which a call (the bell moving) or another program restarts.
/// The timer's Worker alone touches them.
static PINNED: AtomicU64 = AtomicU64::new(0);
static PINNED_BELL: AtomicU32 = AtomicU32::new(0);
static PINNED_SINCE: AtomicU64 = AtomicU64::new(0);
/// Programs the timer ended for an overrun, since boot.
static OVERRUNS: AtomicU64 = AtomicU64::new(0);
/// Threads the timer took at an overrun, their program left running,
/// since boot.
static OVERRUN_TAKES: AtomicU64 = AtomicU64::new(0);
/// Per slot: `tag(generation, 1)` while the slot's thread, taken at an
/// overrun, has not entered the kernel since: the timer then takes it at
/// its deadlines as any thread ([`pins`]), rather than pin it for another
/// whole limit each time it is given the CPU back in its code. Its
/// copies' exactness is already given up until that call.
static OVERRAN: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(0) }; MAX_TASKS];
/// Tick periods a program that may not be taken may hold the CPU in its
/// code, past its tick's deadline, before the timer ends it: 2 s, five
/// times the longest pinned spin the suite runs, and long enough that no
/// service's honest work between two calls comes near it.
pub const OVERRUN_PERIODS: u64 = 200;
/// [`OVERRUN_PERIODS`] in effect (the suite shortens it).
static OVERRUN: AtomicU64 = AtomicU64::new(OVERRUN_PERIODS);
/// How a program the timer ended ends: killed by `SIGKILL`.
const KILLED: u64 = 128 + 9;

/// Programs the timer ended for an overrun since boot, for the suite.
#[cfg(lazyos_tests)]
pub fn overruns() -> u64 {
    OVERRUNS.load(Ordering::Relaxed)
}

/// Threads the timer took at an overrun since boot, for the suite.
#[cfg(lazyos_tests)]
pub fn overrun_takes() -> u64 {
    OVERRUN_TAKES.load(Ordering::Relaxed)
}

/// Set the overrun limit to `periods` (the suite's cases, which put
/// [`OVERRUN_PERIODS`] back); the timer reads it at its next step.
#[cfg(lazyos_tests)]
pub fn set_overrun_periods(periods: u64) {
    OVERRUN.store(periods.max(1), Ordering::Relaxed);
}

/// Whether the program `user` names holds buffer copies: its memory is
/// every thread's of its program, so their copies pin each of them.
fn holds_copies(user: u64) -> bool {
    threads::program_of(slot_of(user)).is_none_or(crate::ipc::shared::pins_to_gate)
}

/// Whether the timer pins the program `user` names to the gate at its
/// deadline: it holds copies, and is no thread taken at an overrun that
/// has not called since.
pub(super) fn pins(user: u64) -> bool {
    holds_copies(user)
        && OVERRAN
            .get(slot_of(user))
            .is_none_or(|word| word.load(Ordering::SeqCst) != tag_of(user))
}

/// The tag [`OVERRAN`] holds for the thread `user` names.
fn tag_of(user: u64) -> u64 {
    (user & !0xffff_ffff) | 1
}

/// Task `slot` entered the kernel (or was reaped): pinned again when it
/// next holds copies in its code.
pub(super) fn called(slot: usize) {
    if let Some(word) = OVERRAN.get(slot) {
        word.store(0, Ordering::SeqCst);
    }
}

/// Whether another task runs a thread of the program `user` names (stage
/// WA4b): a thread of its program's memory with a Worker of its own.
fn has_siblings(user: u64) -> bool {
    let slot = slot_of(user);
    let Some(space) = threads::program_of(slot) else {
        return false;
    };
    (0..MAX_TASKS).any(|other| other != slot && threads::program_of(other) == Some(space))
}

/// What an overrun does to the program it found ([`overrun`]).
#[derive(Clone, Copy)]
pub(super) enum Overran {
    /// Its only thread is ended, after these nanoseconds past its tick.
    Ended(u64),
    /// One of its threads is taken, its program left running.
    Taken(u64),
}

/// The overdue program `user` names may not be taken: wait on the bell
/// (`held` says whether that still holds). While the tick is held that wait
/// has no timeout (only kernel code holds it). A program that holds copies
/// waits out the rest of its overrun at most: one still in its code at the
/// limit, the bell unmoved (no call since), is ended ([`overrun`]).
pub(super) fn pinned(user: u64, held: impl Fn() -> bool) -> u64 {
    if !pins(user) {
        return wait_unless(held);
    }
    let bell = BELL.load(Ordering::SeqCst);
    let now = time::cycles();
    if PINNED.load(Ordering::Relaxed) != user || PINNED_BELL.load(Ordering::Relaxed) != bell {
        PINNED.store(user, Ordering::Relaxed);
        PINNED_BELL.store(bell, Ordering::Relaxed);
        PINNED_SINCE.store(now, Ordering::Relaxed);
    }
    let limit = OVERRUN
        .load(Ordering::Relaxed)
        .saturating_mul(time::PERIOD_NS);
    let over = now.saturating_sub(PINNED_SINCE.load(Ordering::Relaxed));
    if over < limit {
        return wait_unless_for(held, limit - over);
    }
    overrun(user, over)
}

/// The program `user` names held the CPU in its code for `over`
/// nanoseconds past its tick, past the overrun limit, with copies the
/// timer may not take it with at its deadline: take the CPU from it. A
/// program's only thread is ended, its copies dropped as they are (what it
/// wrote since its last call is lost, as a killed task's unsynced writes
/// may be); one of several threads is taken, its program left running
/// (see the module's notes).
fn overrun(user: u64, over: u64) -> u64 {
    if USER
        .compare_exchange(user, 0, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        // It entered the kernel meanwhile: no longer in its code.
        return 1;
    }
    // It may have made a call and gone back to its code between the look
    // and the swap (the tag is the same across calls): its clock started
    // again, or it holds no copy now. Give the CPU straight back.
    if BELL.load(Ordering::SeqCst) != PINNED_BELL.load(Ordering::Relaxed) || !pins(user) {
        USER.store(user, Ordering::SeqCst);
        return 1;
    }
    PINNED.store(0, Ordering::Relaxed);
    // Holding the CPU: no thread of the program starts or ends meanwhile.
    let overran = if has_siblings(user) {
        Overran::Taken(over)
    } else {
        Overran::Ended(over)
    };
    take(user, Some(overran));
    time::until_overdue(GRACE_NS).max(1)
}

/// The tick the timer runs for the program it took past its overrun
/// ([`overrun`]), on the program's task (the current one), the mask
/// closed: end its process, or note the thread taken.
pub(super) fn apply(user: u64, overran: Overran) {
    let slot = slot_of(user);
    match overran {
        Overran::Ended(over) => {
            // Its process ends where it stands, as a fault in user mode
            // ends it (the task is the current one: the timer runs its
            // tick); the scheduler then never picks it, and its reap ends
            // its Worker, still in its code (`threads::retire`, `forget`).
            OVERRUNS.fetch_add(1, Ordering::Relaxed);
            crate::trace::fail!(
                Channel::Proc,
                "WASM",
                "task={slot} overran: {} ms in its code holding buffer copies, ended",
                over / 1_000_000
            );
            crate::task::signal::terminate_current(KILLED);
        }
        Overran::Taken(over) => {
            OVERRUN_TAKES.fetch_add(1, Ordering::Relaxed);
            if let Some(word) = OVERRAN.get(slot) {
                word.store(tag_of(user), Ordering::SeqCst);
            }
            crate::trace::event!(
                Channel::Proc,
                "WASM:OVERRUN",
                task = slot,
                ms = over / 1_000_000,
                action = "taken"
            );
        }
    }
}
