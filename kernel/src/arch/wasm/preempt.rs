//! The deadline timer (stage WA2c, docs/arch-abstraction-plan.md 5.2): what
//! takes the CPU from a program that runs its own code and makes no call.
//!
//! A Worker cannot be interrupted, and the tick is delivered where the mask
//! opens (`gates::tick_if_due`), which a program in its own code never
//! reaches: one that spins kept the CPU for good. So the host runs one more
//! Worker, the timer's, with a kernel instance on a stack of its own. It
//! sleeps until the tick is [`GRACE_NS`] past due, and then, if a program
//! holds the CPU in its code, takes the CPU from it by one compare-and-swap
//! on [`USER`] and runs that tick for it, as a CPU's timer interrupt runs on
//! the interrupted task: the program's user frame is written where its next
//! call's frame goes (the top of its kernel stack, unused while it runs its
//! code) and the scheduler gets it. If the scheduler picks another task,
//! that task's Worker runs and the program's Worker, still in its code, no
//! longer holds the CPU.
//!
//! The program notices only when it next enters the kernel (a call, or the
//! end of `_start`), and the noticing happens in the host, before any
//! kernel frame is pushed (`tools/wasm/host/enter.mjs`): it swaps [`USER`]
//! back, and when that fails it was taken, so it marks its [`STATE`] and
//! waits for the turn of the frame it was taken at ([`TAKEN_AT`]) like any
//! parked Worker. The kernel is therefore entered only by a Worker holding
//! the CPU ([`entered`]): one taken and then reaped, whose kernel stack may
//! be another task's by now, never runs kernel code on it; the host stops
//! it, and ends it when its slot is reaped ([`forget`]). A program picked
//! again before it noticed is let go on in its code instead
//! ([`resume_in_code`]).
//!
//! A taken program runs no kernel code until it is given the CPU back, so
//! a signal sent to it meanwhile is delivered at its next call, as for any
//! program in its code: `SIGKILL` reaps it all the same (its Worker is
//! ended), but a handled or default-ignored signal waits for that call,
//! and a program given the CPU back in its code ([`resume_in_code`]) runs
//! on until then too.
//!
//! A program whose task holds buffer copies is not taken: its copies are
//! exact only because it leaves the CPU inside the kernel
//! (`ipc::shared::copies`), and a taken one would go on writing them while
//! others run; merging them belongs with parallel Workers (WA2d, folded
//! into WA4b). Such a program that spins keeps the CPU until its next call,
//! for [`OVERRUN_PERIODS`] at most: the timer then waits on [`BELL`],
//! which moves when a program next returns to its code (its next call),
//! with that limit as its timeout, rather than look again each period. A
//! program still in its code with the bell unmoved at the limit held the
//! CPU from every other task, input and kill for that long: the timer
//! ends it ([`overrun`]), its copies dropped unsynced (as a killed task's
//! may be), and traces `PROC:WASM:FAIL ... overran`. With no program in its
//! code the timer waits on the bell with no timeout: an idle machine costs
//! it nothing.
//!
//! Only atomics on the timer's Worker: once `run` hands the CPU to the
//! scheduler's pick, the timer's Worker runs beside the one that holds the
//! CPU, so it reads and writes nothing of the kernel's but the atomics
//! here ([`USER`], [`BELL`], the overrun words) and the copies' `HELD`
//! counts; kernel state it touches only while it holds the CPU, between a
//! won swap of [`USER`] and that hand-over ([`take`]).

use super::exec::FRAME_BYTES;
use crate::platform::host;
use crate::task::MAX_TASKS;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use tracefmt::Channel;

/// The program holding the CPU in its own code, `tag(generation, slot +
/// 1)`; 0 while the CPU's holder is in the kernel.
static USER: AtomicU64 = AtomicU64::new(0);
/// Per slot: `tag(generation, TAKEN)` while the timer has taken the CPU
/// from the slot's program, `tag(generation, 2)` once the host noticed it
/// and waits for its turn (`enter.mjs`); 0 otherwise.
static STATE: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(0) }; MAX_TASKS];
/// Per slot: the user frame the timer took the slot's program's CPU at,
/// whose turn the host waits for (`enter.mjs`).
static TAKEN_AT: [AtomicU32; MAX_TASKS] = [const { AtomicU32::new(0) }; MAX_TASKS];
/// Taken, still in its code, not knowing.
const TAKEN: u32 = 1;
/// Moved on each time a program goes back to its code (from a call, or
/// given the CPU back in it); the timer waits on it.
static BELL: AtomicU32 = AtomicU32::new(0);
/// Whether the timer waits on [`BELL`].
static WAITING: AtomicBool = AtomicBool::new(false);
/// Whether the timer's Worker was started.
static STARTED: AtomicBool = AtomicBool::new(false);
/// Programs the timer took the CPU from, since boot.
static TAKES: AtomicU64 = AtomicU64::new(0);
/// The timer's steps since boot, for the suite.
static STEPS: AtomicU64 = AtomicU64::new(0);
/// The program the timer found overdue and pinned (it holds copies), the
/// bell's value then, and when (host nanoseconds): the start of its
/// overrun, which a call (the bell moving) or another program restarts.
/// The timer's Worker alone touches them.
static PINNED: AtomicU64 = AtomicU64::new(0);
static PINNED_BELL: AtomicU32 = AtomicU32::new(0);
static PINNED_SINCE: AtomicU64 = AtomicU64::new(0);
/// Programs the timer ended for an overrun, since boot.
static OVERRUNS: AtomicU64 = AtomicU64::new(0);
/// The top of the timer's own stack (its canary armed, [`start_timer`]).
static TIMER_TOP: AtomicU64 = AtomicU64::new(0);
/// Tick periods a program that may not be taken may hold the CPU in its
/// code, past its tick's deadline, before the timer ends it: 2 s, five
/// times the longest pinned spin the suite runs, and long enough that no
/// service's honest work between two calls comes near it.
pub const OVERRUN_PERIODS: u64 = 200;
/// [`OVERRUN_PERIODS`] in effect (the suite shortens it).
static OVERRUN: AtomicU64 = AtomicU64::new(OVERRUN_PERIODS);
/// How a program the timer ended ends: killed by `SIGKILL`.
const KILLED: u64 = 128 + 9;

/// How late past its period a tick may be before the timer takes it: a
/// program that makes calls takes its ticks itself at the gate, sooner.
const GRACE_NS: u64 = 2_000_000;
/// [`wasm_preempt`]'s answer "wait on the bell", or'ed with the bell's
/// value it saw (the low word) and a timeout in milliseconds (bits 32 to
/// 62; 0 for none).
const WAIT: u64 = 1 << 63;
/// The largest timeout a [`WAIT`] answer carries, in milliseconds.
const WAIT_MS_MAX: u64 = (1 << 31) - 1;

fn tag(generation: u32, low: u32) -> u64 {
    (u64::from(generation) << 32) | u64::from(low)
}

fn state(slot: usize) -> &'static AtomicU64 {
    match STATE.get(slot) {
        Some(word) => word,
        None => panic!("task slot {slot} out of range"),
    }
}

/// The slot a [`USER`] value names.
fn slot_of(user: u64) -> usize {
    (user & 0xffff_ffff) as usize - 1
}

/// Tell the host, on this Worker, where a program's way into the kernel
/// finds its words (`enter.mjs`); before the Worker's program loads.
pub(super) fn tell_host() {
    let (turn, generation) = super::threads::turn_words();
    host::enter_words(&USER, &STATE[0], &TAKEN_AT[0], turn, generation);
}

/// The program of task `slot`, holding the CPU, goes back to its code:
/// the timer may take the CPU from it from now on. Nothing here may take
/// a lock or open the mask (a tick then would hand the CPU over after the
/// buffer copies were filled).
pub(super) fn to_user(slot: usize) {
    let generation = super::threads::generation(slot);
    USER.store(tag(generation, slot as u32 + 1), Ordering::SeqCst);
    ring();
}

/// The program of task `slot` (slot `generation`, as its Worker was
/// started) entered the kernel from its code, let in by the host only
/// once its Worker holds the CPU (`enter.mjs`): this Worker is the
/// slot's again. A task reaped meanwhile is never let in; one here is a
/// broken host, on a kernel stack that may be another task's: stop.
pub(super) fn entered(slot: usize, generation: u32) {
    if super::threads::retired_since(slot, generation) {
        panic!("a reaped task {slot}'s Worker entered the kernel");
    }
    super::threads::set_home(slot);
}

/// The scheduler picked task `slot`'s user frame: if its program never
/// noticed it lost the CPU, let it go on in its code (true); otherwise its
/// Worker waits for its turn as any parked one (false).
pub(super) fn resume_in_code(slot: usize) -> bool {
    let generation = super::threads::generation(slot);
    let word = state(slot);
    if word
        .compare_exchange(
            tag(generation, TAKEN),
            0,
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_err()
    {
        word.store(0, Ordering::SeqCst);
        return false;
    }
    // Back in user mode: in no call, the mask open, this Worker its own.
    super::threads::set_home(slot);
    super::trap::syscall::set_current(0);
    super::irq::reopen();
    USER.store(tag(generation, slot as u32 + 1), Ordering::SeqCst);
    ring();
    true
}

/// `slot` is reaped: whether its program was taken off the CPU in its own
/// code, where its Worker still runs (the host ends it).
pub(super) fn forget(slot: usize) -> bool {
    let was = state(slot).swap(0, Ordering::SeqCst);
    was & 0xffff_ffff == u64::from(TAKEN)
}

/// Programs the timer took the CPU from since boot, for the suite.
#[cfg(lazyos_tests)]
pub fn takes() -> u64 {
    TAKES.load(Ordering::Relaxed)
}

/// The timer's steps since boot, for the suite.
#[cfg(lazyos_tests)]
pub fn steps() -> u64 {
    STEPS.load(Ordering::Relaxed)
}

/// Programs the timer ended for an overrun since boot, for the suite.
#[cfg(lazyos_tests)]
pub fn overruns() -> u64 {
    OVERRUNS.load(Ordering::Relaxed)
}

/// Whether the timer's stack was made and its canary is whole, for the
/// suite (the timer checks it itself at every take, `take`).
#[cfg(lazyos_tests)]
pub fn timer_canary_intact() -> bool {
    let top = TIMER_TOP.load(Ordering::Relaxed);
    top != 0 && super::stack::intact_for_test(top)
}

/// Set the overrun limit to `periods` (the suite's cases, which put
/// [`OVERRUN_PERIODS`] back); the timer reads it at its next step.
#[cfg(lazyos_tests)]
pub fn set_overrun_periods(periods: u64) {
    OVERRUN.store(periods.max(1), Ordering::Relaxed);
}

/// A program went back to its code: move the bell on, and wake the timer
/// if it waits on it. The move comes first, so a timer that saw no waiter
/// flag yet sees the new value (both sequentially consistent).
fn ring() {
    BELL.fetch_add(1, Ordering::SeqCst);
    if WAITING.load(Ordering::SeqCst) {
        host::notify(&BELL);
    }
}

/// Start the timer's Worker, once, from a Worker holding the CPU, before
/// its first program runs.
pub(super) fn start_timer() {
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    // A stack of a task's size, 16-aligned, the timer's for the whole run,
    // with a task stack's canary at its bottom (`stack::arm`), checked at
    // every take: no guard page lies under it either.
    let layout = match core::alloc::Layout::from_size_align(crate::task::KSTACK_SIZE, 16) {
        Ok(layout) => layout,
        Err(_) => panic!("the timer's stack layout"),
    };
    // SAFETY: `layout` has a nonzero size; the bytes are leaked for the
    // whole run, the timer Worker's stack and nothing else's.
    let bottom = unsafe { alloc::alloc::alloc_zeroed(layout) };
    if bottom.is_null() {
        panic!("no memory for the deadline timer's stack");
    }
    let top = bottom as u64 + crate::task::KSTACK_SIZE as u64;
    super::stack::arm(top);
    TIMER_TOP.store(top, Ordering::Relaxed);
    host::start_timer(top, &BELL);
}

/// Whether the timer may not take the CPU from the program `user` names:
/// it holds buffer copies, or the tick is held. Neither changes while the
/// program runs its code (only kernel code changes them, and none runs).
fn declines(user: u64) -> bool {
    crate::ipc::shared::pins_to_gate(slot_of(user)) || !super::timer::tick_open()
}

/// Wait on the bell, unless `still` no longer holds once the timer says
/// it waits (then step again at once): the answer for a state only a
/// program's return to its code can change.
fn wait_unless(still: impl Fn() -> bool) -> u64 {
    wait_unless_for(still, 0)
}

/// [`wait_unless`], waking after `ns` at most (0: no timeout; rounded up
/// to the host's milliseconds).
fn wait_unless_for(still: impl Fn() -> bool, ns: u64) -> u64 {
    WAITING.store(true, Ordering::SeqCst);
    let bell = BELL.load(Ordering::SeqCst);
    if still() {
        let ms = ns.div_ceil(1_000_000).min(WAIT_MS_MAX);
        return WAIT | (ms << 32) | u64::from(bell);
    }
    WAITING.store(false, Ordering::SeqCst);
    0
}

/// The timer's step, on its own Worker: take the CPU for a tick that is
/// overdue from a program in its code, if one is. Returns the nanoseconds
/// to sleep before the next step, or [`WAIT`] with the bell's value: sleep
/// until the bell moves past it.
#[no_mangle]
pub extern "C" fn wasm_preempt() -> u64 {
    STEPS.fetch_add(1, Ordering::Relaxed);
    let user = USER.load(Ordering::SeqCst);
    if user == 0 {
        return wait_unless(|| USER.load(Ordering::SeqCst) == 0);
    }
    WAITING.store(false, Ordering::SeqCst);
    // Calibrated: `arch::init` calibrates at boot, and the timer starts
    // with the first program (`start_timer`), long after, so the
    // uncalibrated answer (a period) never comes here.
    let wait = super::time::until_overdue(GRACE_NS);
    if wait > 0 {
        return wait;
    }
    // A program it may not take: nothing changes until it returns to its
    // code from a call, which rings the bell (no look on a period: that
    // would poll).
    let held = || USER.load(Ordering::SeqCst) == user && declines(user);
    if declines(user) {
        return pinned(user, held);
    }
    if USER
        .compare_exchange(user, 0, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        // It entered the kernel meanwhile, and takes the tick there.
        return 1;
    }
    // It may have made a call between the look and the swap (the tag is
    // the same across calls) and taken a copy in it: look again, holding
    // the CPU now, and give it straight back if so.
    if declines(user) {
        USER.store(user, Ordering::SeqCst);
        return pinned(user, held);
    }
    take(user, None);
    super::time::until_overdue(GRACE_NS).max(1)
}

/// The overdue program `user` names may not be taken: wait on the bell
/// (`held` says whether that still holds). While the tick is held that wait
/// has no timeout (only kernel code holds it). A program that holds copies
/// waits out the rest of its overrun at most: one still in its code at the
/// limit, the bell unmoved (no call since), is ended ([`overrun`]).
fn pinned(user: u64, held: impl Fn() -> bool) -> u64 {
    if !crate::ipc::shared::pins_to_gate(slot_of(user)) {
        return wait_unless(held);
    }
    let bell = BELL.load(Ordering::SeqCst);
    let now = super::time::cycles();
    if PINNED.load(Ordering::Relaxed) != user || PINNED_BELL.load(Ordering::Relaxed) != bell {
        PINNED.store(user, Ordering::Relaxed);
        PINNED_BELL.store(bell, Ordering::Relaxed);
        PINNED_SINCE.store(now, Ordering::Relaxed);
    }
    let limit = OVERRUN
        .load(Ordering::Relaxed)
        .saturating_mul(super::time::PERIOD_NS);
    let over = now.saturating_sub(PINNED_SINCE.load(Ordering::Relaxed));
    if over < limit {
        return wait_unless_for(held, limit - over);
    }
    overrun(user, over)
}

/// The program `user` names held the CPU in its code for `over`
/// nanoseconds past its tick, past the overrun limit, with copies the
/// timer may not take it with: take the CPU from it and end it. Its copies
/// are dropped as they are: what it wrote since its last call is lost, as
/// a killed task's unsynced writes may be.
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
    if BELL.load(Ordering::SeqCst) != PINNED_BELL.load(Ordering::Relaxed)
        || !crate::ipc::shared::pins_to_gate(slot_of(user))
    {
        USER.store(user, Ordering::SeqCst);
        return 1;
    }
    PINNED.store(0, Ordering::Relaxed);
    take(user, Some(over));
    super::time::until_overdue(GRACE_NS).max(1)
}

/// The timer holds the CPU, taken from the program `user` names (one it
/// may take, [`declines`], or one it ends after an overrun of `overran`
/// nanoseconds): run the tick for it. The tick runs on the timer's stack,
/// whose canary is checked first, and on a Worker that hosts no slot: the
/// taken program's memory is its own Worker's, unreachable here (a copy
/// closed in this tick is not synced). Nothing runs before the mask is
/// closed: a lock released with it open would take a due tick here, on
/// the timer's Worker, and park it as the program's task.
fn take(user: u64, overran: Option<u64>) {
    let slot = slot_of(user);
    let generation = (user >> 32) as u32;
    super::irq::disable();
    super::threads::set_home_timer();
    super::stack::check(TIMER_TOP.load(Ordering::Relaxed));
    TAKES.fetch_add(1, Ordering::Relaxed);
    let base = crate::task::kstack_top(slot) - FRAME_BYTES;
    // The frame first: the host reads it once it sees the state.
    TAKEN_AT[slot].store(base as u32, Ordering::SeqCst);
    state(slot).store(tag(generation, TAKEN), Ordering::SeqCst);
    super::program::write_user_frame(base);
    if let Some(over) = overran {
        // Its process ends where it stands, as a fault in user mode ends
        // it (the task is the current one: the timer runs its tick); the
        // scheduler then never picks it, and its reap ends its Worker,
        // still in its code (`threads::retire`, `forget`).
        OVERRUNS.fetch_add(1, Ordering::Relaxed);
        crate::trace::fail!(
            Channel::Proc,
            "WASM",
            "task={slot} overran: {} ms in its code holding buffer copies, ended",
            over / 1_000_000
        );
        crate::task::signal::terminate_current(KILLED);
    }
    let next = super::gates::preempt_gate(base);
    // The scheduler's pick runs; the program's frame, picked again later,
    // gives it the CPU back (`threads::run`), here too if it picked it now.
    super::threads::set_parked(slot, base);
    super::threads::run(crate::task::current(), next);
}
