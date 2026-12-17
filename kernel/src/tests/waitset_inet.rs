//! The `AF_INET` pump's doorbell in a wait set (P4.1, issue #1047): a
//! request an application queues wakes the attached `netd` parked on it, a
//! ring while nobody waits is kept for the next wait, only the attached task
//! may open it, and a takeover by another task hangs the old one's up.

use core::sync::atomic::Ordering;

use super::{rig, EVENTS, INET, WAITS};
use crate::ipc::inet::{self, bell, Addr, Kind as SockKind};
use crate::ipc::notify;
use crate::ipc::waitset::kernel::{self as doorbells, Kind};
use crate::ipc::waitset::HANGUP;
use crate::tests::*;

const PEER: Addr = Addr {
    ip: [10, 0, 2, 2],
    port: 7,
};

/// A connect wakes the parked `netd` (alone, and beside an endpoint), a
/// close while it is not parked satisfies its next wait at once, and the
/// bell is refused to a task that is not the attached `netd`.
pub fn inet_doorbell() -> Result<(), String> {
    let mut rig = rig(0)?;
    inet::reset();
    inet::attach(rig.thread);
    check!(
        doorbells::open(Kind::Inet, task::KERNEL_TASK).is_err(),
        "a task that is not the attached netd opened the bell"
    );
    let bell = rig.bell(Kind::Inet, INET)?;
    for label in ["bell only", "bell and an endpoint"] {
        if label != "bell only" {
            rig.add_endpoint()?;
        }
        let sock = inet::create(SockKind::Stream).ok_or("no socket")?;
        let before = rig.park(label)?;
        sock.begin_connect(PEER)
            .map_err(|e| format!("connect: {e}"))?;
        let mask = rig.finish_wait(before)?;
        check!(mask == 1 << INET, "{label}: connect gave {mask:#x}");
        let _ = notify::take(bell);
        // The close request rings while nobody waits: the next wait returns
        // at once.
        drop(sock);
        let mask = rig.wait_ready()?;
        check!(mask == 1 << INET, "{label}: a pending ring gave {mask:#x}");
        let _ = notify::take(bell);
        while inet::next_request().is_some() {}
    }
    inet::reset();
    check!(
        !bell::is_owner(rig.thread),
        "a detached netd still owns the bell"
    );
    rig.teardown()
}

/// The same task attaching again keeps its doorbell; another task
/// attaching hangs the old owner's up (its parked wait reports `HANGUP` on
/// the item), the old owner can no longer open one, and the new one can.
pub fn inet_takeover() -> Result<(), String> {
    let rig = rig(1)?;
    inet::reset();
    inet::attach(rig.thread);
    let bell = rig.open_bell(Kind::Inet, INET)?;
    let before = rig.park("re-attach")?;
    inet::attach(rig.thread);
    task::preempt_point();
    check!(
        WAITS.load(Ordering::Relaxed) == before,
        "the same netd attaching again ended its wait"
    );
    check!(
        notify::pending(bell).is_some_and(|word| word & notify::PEER_GONE == 0),
        "the same netd attaching again lost its doorbell"
    );
    inet::attach(task::KERNEL_TASK);
    let mask = rig.finish_wait(before)?;
    let events = EVENTS.load(Ordering::Relaxed);
    check!(
        mask == 1 << INET && events & u64::from(HANGUP) != 0,
        "the takeover gave {mask:#x} (events {events:#x})"
    );
    check!(
        doorbells::open(Kind::Inet, rig.thread).is_err(),
        "the replaced netd opened the bell again"
    );
    let theirs = doorbells::open(Kind::Inet, task::KERNEL_TASK)
        .map_err(|e| format!("the new netd's bell: {e:?}"))?;
    rig.drop_bell(INET, bell)?;
    // The new owner's bell rings for the next request, not the old one's.
    let _ = notify::take(theirs);
    let sock = inet::create(SockKind::Stream).ok_or("no socket")?;
    sock.begin_connect(PEER)
        .map_err(|e| format!("connect: {e}"))?;
    check!(
        notify::pending(theirs).is_some_and(|word| word & !notify::PEER_GONE != 0),
        "the new netd's bell did not ring"
    );
    drop(sock);
    inet::reset();
    crate::ipc::waitset::mark_all(notify::release(theirs, true));
    rig.teardown()
}

/// A dead `netd`'s slot keeps nothing: after its teardown the slot is not
/// the pump's, cannot open the bell, and a stranger's teardown changes
/// nothing for a live `netd`.
pub fn inet_dead_netd() -> Result<(), String> {
    let rig = rig(0)?;
    inet::reset();
    inet::attach(rig.thread);
    inet::forget_task(task::KERNEL_TASK);
    check!(
        inet::is_netd(rig.thread) && bell::is_owner(rig.thread),
        "another task's teardown detached the live netd"
    );
    inet::forget_task(rig.thread);
    check!(
        !inet::is_netd(rig.thread) && !bell::is_owner(rig.thread),
        "the dead netd's slot kept the pump"
    );
    check!(
        doorbells::open(Kind::Inet, rig.thread).is_err(),
        "the dead netd's slot opened the bell"
    );
    rig.teardown()
}

/// Soak: 500 takeovers back and forth; every one hangs the parked owner's
/// item up, and no doorbell or notification object is left behind.
pub fn inet_takeover_soak() -> Result<(), String> {
    const ROUNDS: u32 = 500;
    let rig = rig(0)?;
    inet::reset();
    let objects = (doorbells::live(), notify::live());
    for round in 0..ROUNDS {
        inet::attach(rig.thread);
        let bell = rig.open_bell(Kind::Inet, INET)?;
        let before = rig.park("soak")?;
        inet::attach(task::KERNEL_TASK);
        let mask = rig.finish_wait(before)?;
        let events = EVENTS.load(Ordering::Relaxed);
        check!(
            mask == 1 << INET && events & u64::from(HANGUP) != 0,
            "round {round}: the takeover gave {mask:#x} (events {events:#x})"
        );
        rig.drop_bell(INET, bell)?;
        let now = (doorbells::live(), notify::live());
        check!(now == objects, "round {round}: {objects:?} -> {now:?}");
    }
    inet::reset();
    crate::trace::test!("ipc_waitset_inet_takeover_soak:INFO:rounds={ROUNDS}");
    rig.teardown()
}
