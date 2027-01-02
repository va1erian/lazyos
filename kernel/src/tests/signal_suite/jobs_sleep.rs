//! Sleeps of a program that is stopped and goes on (`signal::ends_sleep`).

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::queued::holding;
use super::*;
use crate::arch::time::monotonic_ns;
use crate::task::signal::{bit, SIGCONT, SIGSTOP};

const POLL: u64 = 7;
const NANOSLEEP: u64 = 35;
const FUTEX: u64 = 202;

const EINTR: u64 = (-4i64) as u64;
const EFAULT: u64 = (-14i64) as u64;
const ETIMEDOUT: u64 = (-110i64) as u64;

/// What the peer of a sleeping task does, one step at each of its naps.
static STEP: AtomicU32 = AtomicU32::new(0);
/// How long the peer leaves it stopped.
const STOPPED_NS: u64 = 40_000_000;
static STOPPED_AT: AtomicU64 = AtomicU64::new(0);

/// Send `sig` as step `at`, if that is next. The first is for a sleeping task, so it
/// waits for the idle context to run it.
fn step(at: u32, sig: u8) -> bool {
    let asleep = task::current() != task::harness::nap_hook_owner();
    let now = STEP.load(Ordering::Acquire) == at && (at > 0 || asleep);
    if now {
        STEP.store(at + 1, Ordering::Release);
        let to = task::harness::nap_hook_owner();
        let _ = signal::send_to_slot(task::KERNEL_TASK, to, sig, SigInfo::kernel());
    }
    now
}

/// Stops the sleeper, and lets it go on a while later.
fn stop_and_go() {
    if step(0, SIGSTOP) {
        STOPPED_AT.store(monotonic_ns(), Ordering::Release);
    } else if STEP.load(Ordering::Acquire) == 1 {
        if monotonic_ns() >= STOPPED_AT.load(Ordering::Acquire) + STOPPED_NS {
            step(1, SIGCONT);
        } else if task::current() == task::harness::nap_hook_owner() {
            // It would ask again at once, and the clock stands still meanwhile.
            task::nap();
        }
    }
}

/// The same, with a signal for a handler while it is stopped.
fn stop_and_call() {
    let _ = step(0, SIGSTOP) || step(1, signal::SIGUSR1) || step(2, SIGCONT);
}

fn stopped_in(call: impl Fn() -> u64, peer: fn()) -> (u64, u64) {
    STEP.store(0, Ordering::Release);
    task::harness::set_nap_hook(Some(peer));
    let start = monotonic_ns();
    let ret = call();
    task::harness::set_nap_hook(None);
    (ret, monotonic_ns() - start)
}

/// A sleep that is stopped goes on with the time it had when the program does,
/// and no longer; a handler that is to run ends it.
pub fn sleeps_go_on() -> Result<(), String> {
    holding(|me| {
        let handler = Disposition::Handler {
            handler: 0x40_1000,
            flags: 0,
            restorer: 0x40_2000,
            mask: 0,
        };
        signal::set_action(me, signal::SIGUSR1, handler).map_err(|error| format!("{error:?}"))?;
        signal::set_blocked(me, !bit(signal::SIGUSR1));
        const LENGTH: u64 = 70_000_000;
        // A handler has no program to run in here.
        let bare = process::linux::undelivered_for_test;
        let (time, word) = ([0, LENGTH], 5u32);
        let (time, word) = (time.as_ptr() as u64, &raw const word as u64);
        let calls: [(&str, &dyn Fn() -> u64, u64); 3] = [
            ("nanosleep", &|| bare(NANOSLEEP, [time, 0, 0, 0, 0, 0]), 0),
            (
                "poll",
                &|| bare(POLL, [0, 0, LENGTH / 1_000_000, 0, 0, 0]),
                0,
            ),
            (
                "futex",
                &|| bare(FUTEX, [word, 0, 5, time, 0, 0]),
                ETIMEDOUT,
            ),
        ];
        for (name, call, want) in calls {
            let (ret, took) = stopped_in(call, stop_and_go);
            check!(ret == want, "{name}: {ret:#x}");
            check!(took >= LENGTH, "{name}: {took} ns, too early");
            check!(took < LENGTH + STOPPED_NS, "{name}: {took} ns, afresh");
            check!(STEP.load(Ordering::Acquire) == 2, "{name}: not stopped");
            let (ret, _) = stopped_in(call, stop_and_call);
            check!(ret == EINTR, "{name}: {ret:#x} with a handler");
            signal::harness::clear_pending(me);
        }
        // The kernel's own buffers are good for the time it sleeps, no longer.
        let nowhere = || bare(NANOSLEEP, [time, time, 0, 0, 0, 0]);
        let (ret, _) = stopped_in(nowhere, || {
            crate::user_ptr::set_trust_kernel_pointers(false);
            stop_and_call();
        });
        crate::user_ptr::set_trust_kernel_pointers(true);
        check!(ret == EFAULT, "no place for the time left: {ret:#x}");
        Ok(())
    })
}
