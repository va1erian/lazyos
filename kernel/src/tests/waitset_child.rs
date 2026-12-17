//! The child-exit doorbell in a wait set (`task::childbell`,
//! `Kind::Child`, docs/performance-plan.md P7.1): a supervisor parks on its
//! endpoint and its children's exits at once.
//!
//! The waiting thread of the wait-set rig is given children (kernel threads
//! re-parented to it); finishing one must wake its wait on the doorbell
//! item, an exit while it is not parked must satisfy its next wait at once
//! (the word stays set until taken), and another task's child must not.

use core::sync::atomic::Ordering;

use super::{parcel_bytes, rig, Rig, CHILD, WAITS};
use crate::ipc::channels;
use crate::ipc::notify;
use crate::ipc::waitset::kernel::Kind;
use crate::task::wait::WaitQueue;
use crate::task::{PriorityClass, WaitKind};
use crate::tests::*;

/// Children park here until they are finished.
static NURSERY: WaitQueue = WaitQueue::new(WaitKind::Sleep);

extern "C" fn child() -> ! {
    let me = task::current();
    loop {
        NURSERY.wait(me, None);
    }
}

/// A kernel thread that is a child of the rig's waiting thread.
fn adopt(rig: &Rig) -> Result<usize, String> {
    let slot = task::kthread::spawn_kernel_thread("waitchild", child, PriorityClass::Normal)
        .map_err(|e| format!("spawn child: {e}"))?;
    task::harness::set_parent(slot, rig.thread);
    Ok(slot)
}

/// Reap one finished child as the waiting thread would.
fn reap_as(rig: &Rig) -> Option<(usize, u64)> {
    task::harness::switch_current(rig.thread);
    let reaped = task::reap_child();
    task::harness::switch_current(task::KERNEL_TASK);
    reaped
}

/// One exit wakes the wait (alone and beside an endpoint); an exit while
/// the thread is busy satisfies its next wait at once; after the reap a
/// message still wakes it; a stranger's child does not ring the bell.
pub fn child_doorbell() -> Result<(), String> {
    let mut rig = rig(0)?;
    let bell = rig.bell(Kind::Child, CHILD)?;
    for label in ["bell only", "bell and an endpoint"] {
        if label != "bell only" {
            rig.add_endpoint()?;
        }
        let slot = adopt(&rig)?;
        let before = rig.park(label)?;
        task::harness::finish(slot, 7);
        let mask = rig.finish_wait(before)?;
        check!(mask == 1 << CHILD, "{label}: an exit gave {mask:#x}");
        let _ = notify::take(bell);
        check!(
            reap_as(&rig) == Some((slot, 7)),
            "{label}: the finished child was not reapable"
        );
        if label != "bell only" {
            // Reaped: the wait parks again, and a message still wakes it.
            let before = rig.park(label)?;
            channels::send(rig.senders[0], &parcel_bytes()?).map_err(|e| format!("send: {e:?}"))?;
            let mask = rig.finish_wait(before)?;
            check!(mask == 1, "{label}: a message gave {mask:#x}");
            check!(rig.take(0), "{label}: the message was not there");
        }
    }
    // An exit while the thread is not parked: its next wait returns at once.
    let slot = adopt(&rig)?;
    task::harness::finish(slot, 3);
    let mask = rig.wait_ready()?;
    check!(mask == 1 << CHILD, "a kept exit gave {mask:#x}");
    let _ = notify::take(bell);
    check!(reap_as(&rig) == Some((slot, 3)), "the kept exit's child");
    // A child of someone else does not ring this task's bell.
    let stranger = task::kthread::spawn_kernel_thread("stranger", child, PriorityClass::Normal)
        .map_err(|e| format!("spawn: {e}"))?;
    let before = rig.park("stranger")?;
    task::harness::finish(stranger, 0);
    task::preempt_point();
    check!(
        WAITS.load(Ordering::Relaxed) == before,
        "another task's child woke the wait"
    );
    let slot = adopt(&rig)?;
    task::harness::finish(slot, 0);
    let mask = rig.finish_wait(before)?;
    check!(
        mask == 1 << CHILD,
        "the own child after a stranger gave {mask:#x}"
    );
    let _ = notify::take(bell);
    check!(reap_as(&rig).is_some(), "the own child was not reapable");
    while task::reap_child().is_some() {}
    NURSERY.notify_all();
    rig.teardown()
}

/// Many generations of spawn, exit, wake and reap: every exit wakes exactly
/// one wait, no slot or object is left behind.
pub fn child_soak() -> Result<(), String> {
    const ROUNDS: usize = 300;
    let mut rig = rig(1)?;
    let bell = rig.bell(Kind::Child, CHILD)?;
    let slots_before = (1..task::MAX_TASKS)
        .filter(|slot| task::harness::state(*slot).is_some())
        .count();
    for round in 0..ROUNDS {
        let slot = adopt(&rig)?;
        let before = rig.park("soak")?;
        task::harness::finish(slot, round as u64 & 0xff);
        let mask = rig.finish_wait(before)?;
        check!(mask == 1 << CHILD, "round {round}: an exit gave {mask:#x}");
        let _ = notify::take(bell);
        check!(
            reap_as(&rig) == Some((slot, round as u64 & 0xff)),
            "round {round}: the child was not reaped"
        );
    }
    let slots_after = (1..task::MAX_TASKS)
        .filter(|slot| task::harness::state(*slot).is_some())
        .count();
    check!(
        slots_after == slots_before,
        "slots {slots_before} -> {slots_after} after {ROUNDS} generations"
    );
    rig.teardown()
}
