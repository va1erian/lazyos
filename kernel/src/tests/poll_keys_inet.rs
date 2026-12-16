//! Keyed `epoll_wait` parks on `AF_INET` sockets (issue #1047 E2): a waiter
//! records the socket's keys before its data path exists, so the pump's
//! `bump` after a connect must wake it, and once connected the pair's pipes
//! must; an event on another object must not.

use super::*;
use alloc::sync::Arc;

use crate::ipc::epoll::{Epoll, EPOLLIN, EPOLLOUT};
use crate::ipc::eventfd::EventFd;
use crate::ipc::inet::{self, Addr, Kind};
use crate::task::wait::POLL;
use crate::task::{Fd, TaskState};

fn blocked(slot: usize) -> bool {
    matches!(task::harness::state(slot), Some(TaskState::Blocked { .. }))
}

/// Run `slot`'s `epoll_wait` pass as `sys_epoll_wait` does; park it if
/// nothing was ready. Whether it parked.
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

/// One connect, watched from the moment it was asked for.
fn one_connect(waiter: usize) -> Result<(), String> {
    let sock = inet::create(Kind::Stream).ok_or("create")?;
    let peer = Addr {
        ip: [10, 0, 2, 2],
        port: 7,
    };
    sock.begin_connect(peer)
        .map_err(|e| format!("connect {e}"))?
        .ok_or("a stream connect needs netd")?;
    let epoll = Epoll::new();
    let target = Fd::Inet {
        sock: Arc::clone(&sock),
    };
    Epoll::add(&epoll, 3, target, EPOLLIN | EPOLLOUT, 5).map_err(|()| "add refused")?;
    check!(wait_as(waiter, &epoll), "a connecting socket did not park");
    EventFd::new(0, false)
        .write(1)
        .map_err(|error| format!("write: {error:?}"))?;
    check!(
        blocked(waiter),
        "an unrelated eventfd woke the socket's epoll"
    );
    // The last round's socket queued its close first: acknowledge it, as
    // netd would, and take this socket's connect.
    let request = loop {
        let request = inet::next_request().ok_or("no connect request")?;
        if request.id == sock.id() {
            break request;
        }
        let _ = inet::close_ack(request.id);
    };
    let local = Addr {
        ip: [10, 0, 2, 15],
        port: 49200,
    };
    inet::complete(request.id, 0, local, peer).map_err(|e| format!("complete {e}"))?;
    check!(
        !blocked(waiter),
        "the connect's answer did not wake the epoll"
    );
    check!(
        !wait_as(waiter, &epoll),
        "the connected socket was not writable"
    );
    // Connected: only incoming data is left to wait for.
    epoll.modify(3, EPOLLIN, 5).map_err(|()| "mod refused")?;
    check!(
        wait_as(waiter, &epoll),
        "an idle connected socket did not park"
    );
    inet::net_write(request.id, b"hi").map_err(|e| format!("net_write {e}"))?;
    check!(
        !blocked(waiter),
        "data from the stack did not wake the epoll"
    );
    check!(!wait_as(waiter, &epoll), "the data was not reported");
    POLL.forget(waiter);
    Ok(())
}

fn run(rounds: usize) -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    inet::reset();
    *inet::RESPONDER.lock() = None;
    inet::attach(task::KERNEL_TASK);
    let waiter = task::spawn_fork().map_err(|error| format!("spawn: {error}"))?;
    let outcome = (0..rounds).try_for_each(|_| one_connect(waiter));
    POLL.forget(waiter);
    inet::reset();
    task::harness::finish(waiter, 0);
    while task::reap_child().is_some() {}
    task::harness::reset();
    outcome
}

/// A connect's answer and the stack's data each wake a keyed epoll waiter.
pub fn keyed_epoll_inet() -> Result<(), String> {
    run(1)
}

/// The same, many sockets in a row: no key goes stale and nothing leaks.
pub fn keyed_epoll_inet_soak() -> Result<(), String> {
    run(256)
}
