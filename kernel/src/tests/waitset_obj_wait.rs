//! The blocking side of wait sets: a Realtime kernel thread parks in
//! `waitset::wait::wait` and the kernel task makes its items ready, so every
//! wake is a real signal, delivery or timeout followed by a real context
//! switch.

use core::sync::atomic::{AtomicU64, Ordering};

use super::super::notify_suite::{fresh, parcel};
use super::*;
use super::{add, counts, object_id};
use crate::ipc::channels;
use crate::ipc::waitset::wait::{self, WaitError};
use crate::task::wait::WaitQueue;
use crate::task::{PriorityClass, WaitKind};

/// The set the thread waits on (an object id) and its deadline (0: none).
static SET: AtomicU64 = AtomicU64::new(0);
static DEADLINE: AtomicU64 = AtomicU64::new(0);
/// What the last wait returned: `token << 8 | events` of its first ready
/// item, or a code below.
static LAST: AtomicU64 = AtomicU64::new(0);
static WAITS: AtomicU64 = AtomicU64::new(0);
/// `monotonic_ns` when the last wait returned.
static RETURNED_NS: AtomicU64 = AtomicU64::new(0);
static GATE: WaitQueue = WaitQueue::new(WaitKind::Sleep);
const TIMED_OUT: u64 = u64::MAX;
const GONE: u64 = u64::MAX - 1;
const INTERRUPTED: u64 = u64::MAX - 2;

extern "C" fn waiter() -> ! {
    let me = task::current();
    loop {
        GATE.wait(me, None);
        let deadline = match DEADLINE.load(Ordering::Relaxed) {
            0 => None,
            ns => Some(ns),
        };
        let outcome = match wait::wait(SET.load(Ordering::Relaxed), 4, deadline) {
            Ok(ready) => ready
                .first()
                .map_or(0, |r| (r.token << 8) | u64::from(r.events)),
            Err(WaitError::TimedOut) => TIMED_OUT,
            Err(WaitError::Gone) => GONE,
            Err(WaitError::Interrupted) => INTERRUPTED,
        };
        RETURNED_NS.store(crate::arch::time::monotonic_ns(), Ordering::Relaxed);
        LAST.store(outcome, Ordering::Relaxed);
        WAITS.fetch_add(1, Ordering::Relaxed);
    }
}

struct Rig {
    thread: usize,
}

fn rig(set: u64) -> Result<Rig, String> {
    let thread = task::kthread::spawn_kernel_thread("waitset-obj", waiter, PriorityClass::Realtime)
        .map_err(|e| format!("spawn: {e}"))?;
    task::switch::yield_now();
    check!(GATE.contains(thread), "the thread did not park at its gate");
    SET.store(object_id(set)?, Ordering::Relaxed);
    DEADLINE.store(0, Ordering::Relaxed);
    WAITS.store(0, Ordering::Relaxed);
    Ok(Rig { thread })
}

impl Rig {
    /// The thread runs (it outranks the kernel task) until it parks.
    fn start(&self) -> Result<u64, String> {
        let waits = WAITS.load(Ordering::Relaxed);
        GATE.notify_one();
        task::preempt_point();
        check!(
            !GATE.contains(self.thread),
            "the thread did not leave its gate"
        );
        check!(
            WAITS.load(Ordering::Relaxed) == waits,
            "the wait returned with nothing ready"
        );
        Ok(waits)
    }

    /// What the wait started at `waits` returned.
    fn finish(&self, waits: u64) -> Result<u64, String> {
        task::preempt_point();
        check!(
            WAITS.load(Ordering::Relaxed) == waits + 1,
            "the wait did not return (waits {waits} -> {})",
            WAITS.load(Ordering::Relaxed)
        );
        check!(
            GATE.contains(self.thread),
            "the thread is not back at its gate"
        );
        Ok(LAST.load(Ordering::Relaxed))
    }

    fn teardown(self) {
        task::harness::switch_current(task::KERNEL_TASK);
        channels::forget_task(self.thread);
        task::harness::finish(self.thread, 0);
        GATE.notify_all();
        while task::reap_child().is_some() {}
        task::harness::reset();
    }
}

const ITEM_ENDPOINT: u64 = 10;
const ITEM_NOTIFY: u64 = 20;

/// A parked waiter wakes for a signal, for a delivery, and when its set is
/// closed under it.
pub fn waitset_wakes() -> Result<(), String> {
    fresh()?;
    let before = counts();
    let set = objects::set_create().map_err(|e| format!("set: {e}"))?;
    let (client, server) = channels::create().map_err(|e| format!("{e:?}"))?;
    let (wait_end, signal) = objects::notify_create().map_err(|e| format!("notify: {e}"))?;
    add(set, SOURCE_ENDPOINT, server, ITEM_ENDPOINT)?;
    add(set, SOURCE_NOTIFY, wait_end, ITEM_NOTIFY)?;
    let rig = rig(set)?;
    let result = (|| {
        let waits = rig.start()?;
        objects::notify_signal(signal, 4).map_err(|e| format!("signal: {e}"))?;
        let got = rig.finish(waits)?;
        check!(
            got == ITEM_NOTIFY << 8 | u64::from(READABLE),
            "signal woke with {got:#x}"
        );
        objects::notify_take(wait_end, false).map_err(|e| format!("take: {e}"))?;

        let waits = rig.start()?;
        channels::send(client, &parcel(Vec::new())?).map_err(|e| format!("{e:?}"))?;
        let got = rig.finish(waits)?;
        check!(
            got == ITEM_ENDPOINT << 8 | u64::from(READABLE),
            "send woke with {got:#x}"
        );
        channels::try_recv(server).map_err(|e| format!("{e:?}"))?;

        let waits = rig.start()?;
        objects::close_handle(set).map_err(|e| format!("close: {e}"))?;
        let got = rig.finish(waits)?;
        check!(got == GONE, "closing the set woke with {got:#x}");
        Ok(())
    })();
    rig.teardown();
    let _ = objects::close_handle(set);
    for handle in [wait_end, signal] {
        objects::close_handle(handle).map_err(|e| format!("close: {e}"))?;
    }
    channels::close_endpoint(client).map_err(|e| format!("{e:?}"))?;
    channels::close_endpoint(server).map_err(|e| format!("{e:?}"))?;
    result?;
    check!(counts() == before, "leaked: {:?} -> {:?}", before, counts());
    Ok(())
}

/// A deadline ends a park with nothing ready, not before it passes.
pub fn waitset_deadline() -> Result<(), String> {
    fresh()?;
    let set = objects::set_create().map_err(|e| format!("set: {e}"))?;
    let (wait_end, signal) = objects::notify_create().map_err(|e| format!("notify: {e}"))?;
    add(set, SOURCE_NOTIFY, wait_end, ITEM_NOTIFY)?;
    let rig = rig(set)?;
    let result = (|| {
        const SPAN_NS: u64 = 5_000_000;
        let start = crate::arch::time::monotonic_ns();
        DEADLINE.store(start + SPAN_NS, Ordering::Relaxed);
        let waits = rig.start()?;
        let started = task::ticks();
        while WAITS.load(Ordering::Relaxed) == waits && task::ticks() < started + 50 {
            task::wait_sleep(task::ticks() + 1);
        }
        let got = rig.finish(waits)?;
        check!(got == TIMED_OUT, "the deadline woke with {got:#x}");
        let waited = RETURNED_NS.load(Ordering::Relaxed).saturating_sub(start);
        check!(
            waited >= SPAN_NS,
            "returned after {waited} ns, before the deadline"
        );
        Ok(())
    })();
    rig.teardown();
    for handle in [set, wait_end, signal] {
        objects::close_handle(handle).map_err(|e| format!("close: {e}"))?;
    }
    result
}

/// Thousands of park/wake rounds over both kinds of item, each consumed
/// before the next; nothing is lost and nothing is left registered.
pub fn waitset_soak() -> Result<(), String> {
    fresh()?;
    let before = counts();
    let set = objects::set_create().map_err(|e| format!("set: {e}"))?;
    let (client, server) = channels::create().map_err(|e| format!("{e:?}"))?;
    let (wait_end, signal) = objects::notify_create().map_err(|e| format!("notify: {e}"))?;
    add(set, SOURCE_ENDPOINT, server, ITEM_ENDPOINT)?;
    add(set, SOURCE_NOTIFY, wait_end, ITEM_NOTIFY)?;
    let message = parcel(Vec::new())?;
    let rig = rig(set)?;
    let result = (|| {
        for round in 0..5_000u32 {
            let waits = rig.start().map_err(|e| format!("round {round}: {e}"))?;
            let expect = if round % 2 == 0 {
                objects::notify_signal(signal, 1 << (round % 60))
                    .map_err(|e| format!("round {round}: {e}"))?;
                ITEM_NOTIFY
            } else {
                channels::send(client, &message).map_err(|e| format!("round {round}: {e:?}"))?;
                ITEM_ENDPOINT
            };
            let got = rig
                .finish(waits)
                .map_err(|e| format!("round {round}: {e}"))?;
            check!(got >> 8 == expect, "round {round}: woke with {got:#x}");
            if expect == ITEM_NOTIFY {
                objects::notify_take(wait_end, false).map_err(|e| format!("{round}: {e}"))?;
            } else {
                channels::try_recv(server).map_err(|e| format!("{round}: {e:?}"))?;
            }
        }
        Ok(())
    })();
    rig.teardown();
    for handle in [set, wait_end, signal] {
        objects::close_handle(handle).map_err(|e| format!("close: {e}"))?;
    }
    channels::close_endpoint(client).map_err(|e| format!("{e:?}"))?;
    channels::close_endpoint(server).map_err(|e| format!("{e:?}"))?;
    result?;
    check!(counts() == before, "leaked: {:?} -> {:?}", before, counts());
    Ok(())
}
