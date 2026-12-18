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
//! end of `_start`): its gate entry swaps [`USER`] back first, and when
//! that fails, it was taken, and it waits for its turn like any parked
//! Worker before it touches anything global. A program picked again before
//! it noticed is let go on in its code instead ([`resume_in_code`]). One
//! taken and then killed never comes back: the host ends its Worker when
//! its slot is reaped ([`forget`]), and one that reaches the gate before
//! the host has ended it stops there.
//!
//! A program whose space holds buffer copies is not taken: its copies are
//! exact only because it leaves the CPU inside the kernel
//! (`ipc::shared::copies`); merging them belongs with parallel Workers
//! (WA2d). While nothing runs a program's code the timer waits on [`BELL`]
//! with no timeout: an idle machine costs it nothing.

use super::exec::FRAME_BYTES;
use crate::platform::host;
use crate::task::MAX_TASKS;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// The program holding the CPU in its own code, `tag(generation, slot +
/// 1)`; 0 while the CPU's holder is in the kernel.
static USER: AtomicU64 = AtomicU64::new(0);
/// Per slot: `tag(generation, TAKEN or NOTICED)` while the timer has taken
/// the CPU from the slot's program; 0 otherwise.
static STATE: [AtomicU64; MAX_TASKS] = [const { AtomicU64::new(0) }; MAX_TASKS];
/// Taken, still in its code, not knowing.
const TAKEN: u32 = 1;
/// Taken, and parked in its gate entry for its turn.
const NOTICED: u32 = 2;
/// Moved on when a program starts running its code while the timer waits.
static BELL: AtomicU32 = AtomicU32::new(0);
/// Whether the timer waits on [`BELL`].
static WAITING: AtomicBool = AtomicBool::new(false);
/// Whether the timer's Worker was started.
static STARTED: AtomicBool = AtomicBool::new(false);
/// Programs the timer took the CPU from, since boot.
static TAKES: AtomicU64 = AtomicU64::new(0);

/// How late past its period a tick may be before the timer takes it: a
/// program that makes calls takes its ticks itself at the gate, sooner.
const GRACE_NS: u64 = 2_000_000;
/// [`wasm_preempt`]'s answer "wait on the bell", or'ed with the bell's
/// value it saw.
const WAIT: u64 = 1 << 63;

fn tag(generation: u32, low: u32) -> u64 {
    (u64::from(generation) << 32) | u64::from(low)
}

fn state(slot: usize) -> &'static AtomicU64 {
    match STATE.get(slot) {
        Some(word) => word,
        None => panic!("task slot {slot} out of range"),
    }
}

/// The user frame of `slot`'s program while it runs its code: the frame
/// its calls use, at the top of its kernel stack. Wrapping: a Worker that
/// lost the CPU computes it too, and its task may be reaped by then (its
/// stack gone, `top` 0); such a Worker must not panic, since it holds
/// nothing (the wait it passes the frame to leaves at once).
fn user_frame(top: u64) -> u64 {
    top.wrapping_sub(FRAME_BYTES)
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
/// started) enters the kernel from its code: hold the CPU again. If the
/// timer took it meanwhile, wait for the scheduler to give it back first;
/// a Worker whose task was reaped meanwhile is stopped by the host there.
pub(super) fn from_user(slot: usize, generation: u32) {
    let me = tag(generation, slot as u32 + 1);
    loop {
        if USER
            .compare_exchange(me, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return;
        }
        let taken = state(slot).compare_exchange(
            tag(generation, TAKEN),
            tag(generation, NOTICED),
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
        if taken.is_ok() {
            // The frame `take` parked it at (a Worker retired meanwhile
            // never returns from the wait). Nothing on this path may panic
            // or take a lock: this Worker does not hold the CPU.
            let frame = user_frame(crate::task::kstack_top(slot));
            super::threads::park_taken(slot, frame as u32, generation);
            return;
        }
        if super::threads::retired_since(slot, generation) {
            // Taken, then reaped before it noticed: the host ends this
            // Worker (`forget` told it to); it must never be handed a task
            // first, as a Worker that left its wait would be.
            host::stop_worker();
        }
        // The timer is between its swap and its mark: a few instructions.
        core::hint::spin_loop();
    }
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

/// Wake the timer if it waits for a program to run.
fn ring() {
    if WAITING.load(Ordering::SeqCst) {
        BELL.fetch_add(1, Ordering::SeqCst);
        host::notify(&BELL);
    }
}

/// Start the timer's Worker, once, from a Worker holding the CPU, before
/// its first program runs.
pub(super) fn start_timer() {
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    // A stack of a task's size, the timer's for the whole run.
    let stack = alloc::vec![0u8; crate::task::KSTACK_SIZE].leak();
    let top = stack.as_ptr() as u64 + stack.len() as u64;
    host::start_timer(top & !15, &BELL);
}

/// The timer's step, on its own Worker: take the CPU for a tick that is
/// overdue from a program in its code, if one is. Returns the nanoseconds
/// to sleep before the next step, or [`WAIT`] with the bell's value: sleep
/// until the bell moves past it.
#[no_mangle]
pub extern "C" fn wasm_preempt() -> u64 {
    let user = USER.load(Ordering::SeqCst);
    if user == 0 {
        WAITING.store(true, Ordering::SeqCst);
        let bell = BELL.load(Ordering::SeqCst);
        if USER.load(Ordering::SeqCst) == 0 {
            return WAIT | u64::from(bell);
        }
        WAITING.store(false, Ordering::SeqCst);
        return 0;
    }
    WAITING.store(false, Ordering::SeqCst);
    let wait = super::time::until_overdue(GRACE_NS);
    if wait > 0 {
        return wait;
    }
    // A tick held, or a program that may not be taken: no tick runs, so
    // the next look is a period away, never at once (that would poll).
    if !super::timer::tick_open() {
        return super::time::PERIOD_NS;
    }
    if USER
        .compare_exchange(user, 0, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        // It entered the kernel meanwhile, and takes the tick there.
        return 1;
    }
    if !take(user) {
        return super::time::PERIOD_NS;
    }
    super::time::until_overdue(GRACE_NS).max(1)
}

/// The timer holds the CPU, taken from the program `user` names: run the
/// tick for it (true), or give the CPU straight back (false).
fn take(user: u64) -> bool {
    let slot = (user & 0xffff_ffff) as usize - 1;
    let generation = (user >> 32) as u32;
    super::irq::disable();
    if crate::ipc::shared::pins_to_gate(super::aspace::loaded()) {
        super::irq::reopen();
        USER.store(user, Ordering::SeqCst);
        return false;
    }
    TAKES.fetch_add(1, Ordering::Relaxed);
    state(slot).store(tag(generation, TAKEN), Ordering::SeqCst);
    let base = user_frame(crate::task::kstack_top(slot));
    super::program::write_user_frame(base);
    let next = super::gates::preempt_gate(base);
    // The scheduler's pick runs; the program's frame, picked again later,
    // gives it the CPU back (`threads::run`), here too if it picked it now.
    super::threads::set_parked(slot, base);
    super::threads::run(crate::task::current(), next);
    true
}
