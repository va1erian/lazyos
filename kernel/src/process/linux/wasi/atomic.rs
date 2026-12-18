//! The kernel's side of a WASI program's `memory.atomic.wait32`, `wait64`
//! and `notify` (stage WA4b): the loader routed each to the
//! `lazyos.atomic_*` imports (`wasmprog::waits`), so a thread that waits
//! parks here, on the Linux futex queue keyed by its address space and the
//! word, and gives the CPU to another; a notify wakes the threads parked on
//! that word. The answers are the instructions' own: 0 woken ("ok"), 1 not
//! equal, 2 timed out, the count woken for a notify. An address the
//! instruction would trap on (out of bounds, not naturally aligned) is
//! [`TRAP`], on which the routing's helper executes `unreachable`.
//!
//! The compare and the park are one step: a WASI call runs with the mask
//! closed and one CPU in the kernel, so no notify can come between them,
//! as for `futex(FUTEX_WAIT)`.

use super::super::futex_queue::{self as queue, Key};
use super::super::time::deadline_after_ns;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::task::WakeReason;
use crate::user_ptr;

/// Waits that parked, since boot: the suite's evidence that a program's
/// waits reached the kernel (a wait left in the program's code never
/// parks here).
static PARKS: AtomicU64 = AtomicU64::new(0);

/// How many waits parked here since boot.
#[cfg(lazyos_tests)]
pub(crate) fn parks() -> u64 {
    PARKS.load(Ordering::Relaxed)
}

/// The routed calls' numbers in the WASI gate, past every preview 1
/// function (`wasiabi::FUNCS`); the exports are `arch::wasm::waits`.
pub(crate) const WAIT32: u64 = 0x100;
pub(crate) const WAIT64: u64 = 0x101;
pub(crate) const NOTIFY: u64 = 0x102;

/// What the helper traps on.
const TRAP: u64 = u64::MAX;
const WOKEN: u64 = 0;
const NOT_EQUAL: u64 = 1;
const TIMED_OUT: u64 = 2;

/// Every bit: WebAssembly's waits have no bitset.
const ALL: u32 = u32::MAX;

/// Whether `nr` is one of the routed calls.
pub(super) fn is_atomic(nr: u64) -> bool {
    (WAIT32..=NOTIFY).contains(&nr)
}

/// Routed call `nr` with its words: `[address, expected, timeout]` for a
/// wait (the address with the instruction's offset added, in 64 bits; the
/// timeout in nanoseconds, negative for none), `[address, count]` for a
/// notify.
pub(super) fn call(nr: u64, a: [u64; 6]) -> u64 {
    match nr {
        WAIT32 => wait(a[0], 4, a[1] & 0xffff_ffff, a[2] as i64),
        WAIT64 => wait(a[0], 8, a[1], a[2] as i64),
        _ => notify(a[0], a[1] as u32),
    }
}

/// Read the `width`-byte word at `addr`, or `None` when the instruction
/// would trap: not aligned to its width, or not inside the memory.
fn word(addr: u64, width: u64) -> Option<u64> {
    if !addr.is_multiple_of(width) {
        return None;
    }
    if width == 4 {
        user_ptr::try_read::<u32>(addr).ok().map(u64::from)
    } else {
        user_ptr::try_read::<u64>(addr).ok()
    }
}

/// `memory.atomic.wait32`/`wait64`: park while the word holds `expected`.
fn wait(addr: u64, width: u64, expected: u64, timeout: i64) -> u64 {
    let Some(value) = word(addr, width) else {
        return TRAP;
    };
    if value != expected {
        return NOT_EQUAL;
    }
    let deadline = match u64::try_from(timeout) {
        // A timeout of 0 compares and returns.
        Ok(0) => return TIMED_OUT,
        Ok(ns) => Some(deadline_after_ns(ns)),
        Err(_) => None,
    };
    PARKS.fetch_add(1, Ordering::Relaxed);
    match queue::wait(Key::current(addr), ALL, deadline) {
        WakeReason::TimedOut => TIMED_OUT,
        // A signal ends the wait early: "woken" makes the program's loop
        // look at its word again, as after any wake (the kill of a dying
        // task is taken at the gate's exit). It cannot make that loop
        // spin: a signal interrupts a wait once, when it is sent
        // (`signal::control::wake_blocked_thread`), and parking again looks
        // at no pending signal (`futex_queue::wait` checks only a kill), so
        // a signal left pending (a WASI program installs no handler; a
        // default-ignored one stays) wakes the next wait no more.
        WakeReason::Woken | WakeReason::Interrupted => WOKEN,
    }
}

/// `memory.atomic.notify`: wake up to `count` threads parked on the word.
fn notify(addr: u64, count: u32) -> u64 {
    if word(addr, 4).is_none() {
        return TRAP;
    }
    queue::wake(Key::current(addr), ALL, count as usize) as u64
}
