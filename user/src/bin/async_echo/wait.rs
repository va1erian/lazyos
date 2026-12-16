//! The wait checks of `async_echo` (issues #309, #1047): a selector that
//! parks on in-flight calls and one-way endpoints together, a call that ends
//! at its own deadline while the task sleeps in a wait set, more calls than
//! the old eight-item wait named, and two endpoints plus a topic
//! subscription in one wait set.

use alloc::vec::Vec;
use user::trace;

use messenger_generated::os_lazy_messenger_topics_v1 as topics_wire;
use user::central::Bus;
use user::messenger::waitset::{Doorbell, Ready, WaitSet};
use user::messenger::{self, errno, Endpoint, Error};
use user::messenger_async::{Event, Selector};
use user::sys;

use super::{note, report, request, require, serve_once, text_of};

type Check = core::result::Result<(), ()>;

/// Run every check in order.
pub fn checks() -> Check {
    mixed_check()?;
    deadline_check()?;
    many_check()?;
    topic_check()
}

/// Two calls in flight plus two receives: a message wakes the step while
/// both calls are open, then the newer call is reported before the older.
fn mixed_check() -> Check {
    let (client_a, server_a) = messenger::create_pair().map_err(report)?;
    let (client_b, server_b) = messenger::create_pair().map_err(report)?;
    let (sender_c, inbox_c) = messenger::create_pair().map_err(report)?;
    let (sender_d, inbox_d) = messenger::create_pair().map_err(report)?;
    let mut selector = Selector::new();
    let older = selector
        .call(client_a, request(1, "older"), None)
        .map_err(report)?;
    let newer = selector
        .call(client_b, request(1, "newer"), None)
        .map_err(report)?;
    let recv_c = selector.recv(inbox_c);
    let recv_d = selector.recv(inbox_d);

    sender_d.send(&note("on-d")).map_err(report)?;
    let first = selector.step().map_err(report)?;
    let message_first = matches!(&first, Event::Recv { index, message }
        if *index == recv_d && text_of(&message.parcel).as_deref() == Some("on-d"));

    serve_once(server_b).map_err(report)?;
    let second = selector.step().map_err(report)?;
    let newer_first = matches!(&second, Event::Call { index, result: Ok(reply) }
        if *index == newer && text_of(reply).as_deref() == Some("newer"));

    serve_once(server_a).map_err(report)?;
    let third = selector.step().map_err(report)?;
    let older_last = matches!(third, Event::Call { index, result: Ok(_) } if index == older);

    sender_c.send(&note("on-c")).map_err(report)?;
    let fourth = selector.step().map_err(report)?;
    let last = matches!(fourth, Event::Recv { index, .. } if index == recv_c);
    let idle = selector.step().map_err(report)? == Event::Idle;
    close_all(&[
        client_a, server_a, client_b, server_b, sender_c, inbox_c, sender_d, inbox_d,
    ]);
    require(
        "WAIT:MIXED",
        message_first && newer_first && older_last && last && idle,
    )
}

/// A call nobody serves, beside an idle endpoint: the task sleeps in a wait
/// set holding the endpoint and the call-completion doorbell (no spinning:
/// the kernel bounds the park by the call's deadline, so it returns once,
/// after it) and the call reports `-ETIMEDOUT`.
fn deadline_check() -> Check {
    const TICKS: u64 = 5;
    let (client, server) = messenger::create_pair().map_err(report)?;
    let (sender, inbox) = messenger::create_pair().map_err(report)?;
    let start = sys::clock();
    let txn = client
        .begin_call(&request(1, "late"), Some(start + TICKS))
        .map_err(report)?;
    let mut waits = WaitSet::new().map_err(report)?;
    waits.add_endpoint(inbox, 0).map_err(report)?;
    waits.add_doorbell(Doorbell::Calls, 1).map_err(report)?;
    // A doorbell opens rung once (its source may hold work already).
    waits.take_doorbell(1);
    let ready = waits.wait_mask(None).map_err(report)?;
    let slept = sys::clock() - start;
    let timed_out = matches!(client.await_reply(txn),
        Err(Error::Errno(code)) if code == -errno::ETIMEDOUT);
    close_all(&[client, server, sender, inbox]);
    require(
        "WAIT:DEADLINE",
        ready & 0b11 == 0b10 && timed_out && slept + 1 >= TICKS,
    )
}

/// More calls than the old eight-item wait could name: only the last one is
/// answered, and the step reports it.
fn many_check() -> Check {
    const CALLS: usize = 10;
    let mut selector = Selector::new();
    let mut pairs = Vec::new();
    for _ in 0..CALLS {
        let (client, server) = messenger::create_pair().map_err(report)?;
        selector
            .call(client, request(1, "many"), None)
            .map_err(report)?;
        pairs.push((client, server));
    }
    serve_once(pairs[CALLS - 1].1).map_err(report)?;
    let event = selector.step().map_err(report)?;
    let last = matches!(event, Event::Call { index, result: Ok(_) } if index == CALLS - 1);
    // Closing the servers ends the other calls with a dead peer, each
    // reported once (the clients stay open so the transactions survive).
    for &(_, server) in &pairs {
        let _ = server.close();
    }
    let mut drained = 0;
    while let Ok(Event::Call { result: Err(_), .. }) = selector.step() {
        drained += 1;
    }
    for &(client, _) in &pairs {
        let _ = client.close();
    }
    require("WAIT:MANY", last && drained == CALLS - 1)
}

/// Two endpoints and a topic subscription's notification in one wait set:
/// a publish wakes it on the subscription's token only. Skipped when the
/// image runs no topics broker (no `messengerd`).
fn topic_check() -> Check {
    let Ok(mut bus) = Bus::connect_waiting() else {
        trace::line!(trace::Channel::Async, "WAIT:TOPIC:SKIP");
        return Ok(());
    };
    let mut subscription = bus
        .subscribe(topics_wire::TOPIC_DEMO_WAITANY)
        .map_err(report)?;
    let (sender_a, inbox_a) = messenger::create_pair().map_err(report)?;
    let (sender_b, inbox_b) = messenger::create_pair().map_err(report)?;
    let mut set = WaitSet::new().map_err(report)?;
    set.add_endpoint(inbox_a, 0).map_err(report)?;
    set.add_endpoint(inbox_b, 1).map_err(report)?;
    set.add_notify(subscription.notify(), 2).map_err(report)?;
    bus.publish(topics_wire::TOPIC_DEMO_WAITANY, b"ping", false)
        .map_err(report)?;
    let mut ready = [Ready::default(); 4];
    let count = set
        .wait(&mut ready, Some(sys::clock() + 500))
        .map_err(report)?;
    subscription.ready();
    let event = subscription.try_next().map_err(report)?;
    drop(set);
    close_all(&[sender_a, inbox_a, sender_b, inbox_b]);
    let _ = subscription.unsubscribe();
    let woke = count == 1 && ready[0].token == 2;
    require("WAIT:TOPIC", woke && event.is_some())
}

/// Close every endpoint (best effort: the checks are done with them).
fn close_all(endpoints: &[Endpoint]) {
    for &endpoint in endpoints {
        let _ = endpoint.close();
    }
}
