//! Task state and the kill protocol.
//!
//! One word per task says where its thread is. Only the transitions below
//! exist, each a compare-and-swap, so a kill and a syscall entry or return
//! that race are decided by whichever swap lands first:
//!
//! ```text
//! USER    -> KERNEL   syscall entry (the task)
//! KERNEL  -> USER     syscall return (the task)
//! USER    -> KILLED   kill of a task running its program: the killer reaps
//!                     it and asks the page to terminate the Worker
//! KERNEL  -> DYING    kill of a task inside a syscall: the task reaps itself
//!                     at return, after waking if it was blocked
//! DYING   -> DEAD     the task, on its way out
//! ```
//!
//! A Worker is never terminated while its task is in `KERNEL`: that would
//! strand the entry lock or a half-done update for every other task.

use core::arch::wasm32::{memory_atomic_notify, memory_atomic_wait32};
use core::sync::atomic::{AtomicU32, Ordering::*};

use crate::MAX_TASKS;

pub const FREE: u32 = 0;
pub const USER: u32 = 1;
pub const KERNEL: u32 = 2;
pub const KILLED: u32 = 3;
pub const DYING: u32 = 4;
pub const DEAD: u32 = 5;

static STATE: [AtomicU32; MAX_TASKS] = [const { AtomicU32::new(FREE) }; MAX_TASKS];
/// The word a blocked task sleeps on; a waker bumps it and notifies.
static WAKE: [AtomicU32; MAX_TASKS] = [const { AtomicU32::new(0) }; MAX_TASKS];
/// Syscall entries per task, for the host's "it stopped entering" check.
static ENTRIES: [AtomicU32; MAX_TASKS] = [const { AtomicU32::new(0) }; MAX_TASKS];
/// Never notified: a task that must not run again sleeps here.
static PARK: AtomicU32 = AtomicU32::new(0);
pub static REAPED: AtomicU32 = AtomicU32::new(0);

pub fn state_addr() -> u32 {
    STATE.as_ptr() as u32
}

pub fn count_addr() -> u32 {
    ENTRIES.as_ptr() as u32
}

pub fn born(task: usize) {
    STATE[task].store(USER, Release);
}

/// Syscall entry. A task that was killed while in its program never gets in.
pub fn enter(me: usize) {
    if STATE[me]
        .compare_exchange(USER, KERNEL, AcqRel, Relaxed)
        .is_err()
    {
        loop {
            // SAFETY: `PARK` is a live static in the shared kernel memory.
            unsafe { memory_atomic_wait32(PARK.as_ptr().cast(), 0, -1) };
        }
    }
    ENTRIES[me].fetch_add(1, Relaxed);
}

/// Syscall return, with no kernel lock held.
pub fn leave(me: usize) {
    if STATE[me]
        .compare_exchange(KERNEL, USER, AcqRel, Relaxed)
        .is_ok()
    {
        return;
    }
    // DYING: a kill arrived while this task was in the kernel.
    crate::lock();
    reap(me);
    crate::unlock();
    // SAFETY: the host import unwinds this Worker; no lock is held.
    unsafe { crate::exit_now() }
}

/// Release what the task owned. Caller holds the entry lock.
pub fn reap(task: usize) {
    let was = STATE[task].swap(DEAD, AcqRel);
    // KILLED was reaped by its killer.
    if was != DEAD && was != FREE && was != KILLED {
        crate::sys::forget_waiter(task);
        REAPED.fetch_add(1, Relaxed);
    }
}

pub fn in_kernel(me: usize) -> bool {
    matches!(STATE[me].load(Acquire), KERNEL | DYING)
}

pub fn dying(me: usize) -> bool {
    STATE[me].load(Acquire) == DYING
}

/// The value to pass to [`sleep`]; read it under the entry lock, before
/// publishing where this task waits.
pub fn wake_token(me: usize) -> u32 {
    WAKE[me].load(Acquire)
}

/// Sleep until woken. Called with the entry lock released; a wake that came
/// after `token` was read returns at once.
pub fn sleep(me: usize, token: u32) {
    // SAFETY: `WAKE` is a live static in the shared kernel memory.
    unsafe { memory_atomic_wait32(WAKE[me].as_ptr().cast(), token as i32, -1) };
}

/// Wake a task blocked in [`sleep`]. Caller holds the entry lock.
pub fn wake(task: usize) {
    WAKE[task].fetch_add(1, AcqRel);
    // SAFETY: as in `sleep`.
    unsafe { memory_atomic_notify(WAKE[task].as_ptr().cast(), 1) };
}

/// Kill `target`. Caller holds the entry lock. Returns the state the target
/// was caught in (`USER` or `KERNEL`), or 0 if it was already gone.
pub fn kill(target: usize) -> i64 {
    if target >= MAX_TASKS {
        return crate::EINVAL;
    }
    loop {
        match STATE[target].load(Acquire) {
            USER => {
                if STATE[target]
                    .compare_exchange(USER, KILLED, AcqRel, Relaxed)
                    .is_ok()
                {
                    // It can no longer enter the kernel, so it owns nothing
                    // that changes from here: reap now, terminate at leisure.
                    crate::sys::forget_waiter(target);
                    REAPED.fetch_add(1, Relaxed);
                    // SAFETY: plain host import.
                    unsafe { crate::terminate(target as u32) };
                    return USER as i64;
                }
            }
            KERNEL => {
                if STATE[target]
                    .compare_exchange(KERNEL, DYING, AcqRel, Relaxed)
                    .is_ok()
                {
                    wake(target);
                    return KERNEL as i64;
                }
            }
            _ => return 0,
        }
    }
}

pub fn force_killed(task: usize) -> bool {
    task < MAX_TASKS
        && STATE[task]
            .compare_exchange(USER, KILLED, AcqRel, Relaxed)
            .is_ok()
}
