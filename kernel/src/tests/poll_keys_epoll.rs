//! Keyed `epoll_wait` parks (issue #1047 E2): an `epoll_wait` that found
//! nothing parks with its interests' keys and its own instance's, so an event
//! on an object it does not watch (another eventfd, a pipe) leaves it asleep,
//! while its eventfd, an `epoll_ctl` on its instance, or any event once it
//! watches an unkeyed descriptor wakes it.

use super::*;
use alloc::sync::Arc;

use crate::ipc::epoll::{Epoll, EPOLLIN};
use crate::ipc::eventfd::EventFd;
use crate::task::wait::POLL;
use crate::task::{Fd, TaskState};

fn fresh() {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
}

fn blocked(slot: usize) -> bool {
    matches!(task::harness::state(slot), Some(TaskState::Blocked { .. }))
}

/// Run `slot`'s `epoll_wait` pass on `epoll` as `sys_epoll_wait` does, and
/// park it if nothing was ready: whether it parked.
fn wait_as(slot: usize, epoll: &Arc<Epoll>) -> bool {
    task::harness::switch_current(slot);
    task::poll_scan_begin();
    task::pollwait::note(Some([Epoll::key(epoll), 0, 0]));
    let ready = epoll.ready(4);
    task::harness::switch_current(task::KERNEL_TASK);
    if !ready.is_empty() {
        return false;
    }
    POLL.park_ns(slot, None);
    true
}

/// An epoll holding one eventfd, as descriptor 3.
fn epoll_on(event: &Arc<EventFd>) -> Result<Arc<Epoll>, String> {
    let epoll = Epoll::new();
    let target = Fd::Event {
        event: Arc::clone(event),
    };
    Epoll::add(&epoll, 3, target, EPOLLIN, 7).map_err(|()| String::from("add refused"))?;
    Ok(epoll)
}

/// The rules for one waiter.
pub fn keyed_epoll() -> Result<(), String> {
    fresh();
    let waiter = task::spawn_fork().map_err(|error| format!("spawn: {error}"))?;
    let (mine, other) = (EventFd::new(0, false), EventFd::new(0, false));
    let epoll = epoll_on(&mine)?;

    check!(wait_as(waiter, &epoll), "an empty epoll did not park");
    other
        .write(1)
        .map_err(|error| format!("write: {error:?}"))?;
    task::notify_poll_key(0x1234_0000);
    check!(
        blocked(waiter),
        "another eventfd or a pipe woke an epoll that does not watch it"
    );
    mine.write(1).map_err(|error| format!("write: {error:?}"))?;
    check!(!blocked(waiter), "its own eventfd did not wake it");
    check!(!wait_as(waiter, &epoll), "the eventfd was not reported");
    mine.read().map_err(|error| format!("read: {error:?}"))?;

    check!(wait_as(waiter, &epoll), "a drained epoll did not park");
    task::notify_poll_key(Epoll::key(&epoll));
    check!(
        !blocked(waiter),
        "an epoll_ctl on its instance did not wake it"
    );

    // An unkeyed interest (a nested epoll) makes it wake on everything.
    let inner = Epoll::new();
    Epoll::add(&epoll, 4, Fd::Epoll { epoll: inner }, EPOLLIN, 8)
        .map_err(|()| String::from("nested add refused"))?;
    check!(wait_as(waiter, &epoll), "the nested epoll did not park");
    other
        .write(1)
        .map_err(|error| format!("write: {error:?}"))?;
    check!(
        !blocked(waiter),
        "an epoll watching an unkeyed descriptor slept through an event"
    );

    POLL.forget(waiter);
    task::harness::finish(waiter, 0);
    while task::reap_child().is_some() {}
    task::harness::reset();
    Ok(())
}

/// A unix listener's `connect` wakes the epoll that watches it, and an
/// event elsewhere does not.
pub fn keyed_epoll_listener() -> Result<(), String> {
    use crate::ipc::pipe::{Side, SocketPair};
    use crate::ipc::unix::Listener;
    fresh();
    let waiter = task::spawn_fork().map_err(|error| format!("spawn: {error}"))?;
    let listener = Listener::unnamed();
    listener.listen();
    let epoll = Epoll::new();
    let target = Fd::UnixListener {
        listener: Arc::clone(&listener),
    };
    Epoll::add(&epoll, 3, target, EPOLLIN, 9).map_err(|()| String::from("add refused"))?;
    check!(wait_as(waiter, &epoll), "an idle listener did not park");
    EventFd::new(0, false)
        .write(1)
        .map_err(|error| format!("write: {error:?}"))?;
    check!(
        blocked(waiter),
        "an unrelated eventfd woke the listener's epoll"
    );
    let pair = SocketPair::new().ok_or("no pair")?;
    listener.connect(Arc::clone(&pair));
    check!(
        !blocked(waiter),
        "a connect did not wake the listener's epoll"
    );
    check!(!wait_as(waiter, &epoll), "the connection was not reported");
    if let Some(pending) = listener.take_pending() {
        pending.close(Side::A);
    }
    POLL.forget(waiter);
    task::harness::finish(waiter, 0);
    while task::reap_child().is_some() {}
    task::harness::reset();
    Ok(())
}

/// 32 waiters, each with its own epoll on its own eventfd, and 50 000 random
/// eventfd writes: a write wakes exactly the waiter of its eventfd (when
/// parked) and nobody else, and the queue is empty at the end.
pub fn keyed_epoll_soak() -> Result<(), String> {
    const WAITERS: usize = 32;
    fresh();
    let mut waiters = Vec::new();
    let mut events = Vec::new();
    let mut epolls = Vec::new();
    for _ in 0..WAITERS {
        waiters.push(task::spawn_fork().map_err(|error| format!("spawn: {error}"))?);
        let event = EventFd::new(0, false);
        epolls.push(epoll_on(&event)?);
        events.push(event);
    }
    for index in 0..WAITERS {
        check!(
            wait_as(waiters[index], &epolls[index]),
            "waiter {index} did not park"
        );
    }
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    for round in 0..50_000u32 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let index = (seed % WAITERS as u64) as usize;
        let was_parked = blocked(waiters[index]);
        let parked_before = POLL.len();
        events[index]
            .write(1)
            .map_err(|error| format!("write: {error:?}"))?;
        let woken = parked_before - POLL.len();
        check!(
            woken == usize::from(was_parked) && !blocked(waiters[index]),
            "round {round}: eventfd {index} woke {woken} (its waiter was parked: {was_parked})"
        );
        events[index]
            .read()
            .map_err(|error| format!("read: {error:?}"))?;
        let again = ((seed >> 20) % WAITERS as u64) as usize;
        if !blocked(waiters[again]) {
            check!(
                wait_as(waiters[again], &epolls[again]),
                "round {round}: a drained epoll {again} did not park"
            );
        }
    }
    for &slot in &waiters {
        POLL.forget(slot);
        task::harness::finish(slot, 0);
    }
    while task::reap_child().is_some() {}
    check!(
        POLL.is_empty(),
        "{} entries left on the poll queue",
        POLL.len()
    );
    task::harness::reset();
    Ok(())
}
