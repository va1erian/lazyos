//! Notifications and the subscription lifecycle against the scripted broker.

use libmessenger::client::Deadline;
use std::cell::RefCell;
use std::rc::Rc;

use messenger_generated::os_lazy_messenger_topics_v1 as topics;

use super::test_fake::{Fake, Shared};
use super::tests::{client, subscribed};
use super::{Qos, Subscriber};

// -- Notifications -----------------------------------------------------------

#[test]
fn the_broker_signals_once_per_empty_read_ring() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Buffered);
    let notify = c.notify_of(id).unwrap();
    assert_eq!(c.notify_handles(), vec![notify]);
    assert!(c.ready().is_empty(), "nothing written yet");

    c.transport.publish(id.0, "a/1", b"x");
    c.transport.publish(id.0, "a/2", b"y");
    assert_eq!(c.ready(), vec![id], "the first write signals");
    assert!(c.ready().is_empty(), "the word was taken");

    // Not read yet: the ring is not armed, so the broker signals no more...
    c.transport.publish(id.0, "a/3", b"z");
    assert!(c.ready().is_empty());
    // ...until a read finds it empty and arms it again.
    assert_eq!(c.drain(id, 10).events.len(), 3);
    c.transport.publish(id.0, "a/4", b"w");
    assert_eq!(c.ready(), vec![id]);
}

#[test]
fn the_retained_replay_written_before_the_reply_is_signalled() {
    // The ring is armed before the subscribe goes out, so what the broker
    // writes in its answer (a replay) signals like any later event.
    let mut c = client();
    let id = subscribed(&mut c, Qos::Latest);
    c.transport.publish(id.0, "a/state", b"r");
    assert_eq!(c.ready(), vec![id]);
    assert_eq!(c.drain(id, 4).events[0].topic, "a/state");
}

#[test]
fn a_gone_broker_is_read_out_and_then_reported() {
    let mut c = client();
    let a = subscribed(&mut c, Qos::Buffered);
    let b = subscribed(&mut c, Qos::Buffered);
    c.transport.publish(a.0, "a/last", b"1");
    c.transport.exit();
    assert_eq!(c.check(a), Ok(true));
    // What the broker wrote before it went is still read, then the ring
    // says the broker is gone.
    let drained = c.drain(a, 10);
    assert_eq!(drained.events.len(), 1);
    assert_eq!(drained.error, Some(-32));
    // The other subscription learns it at its own check.
    assert_eq!(c.drain(b, 10).error, None);
    assert!(c.ready().contains(&b));
    assert_eq!(c.drain(b, 10).error, Some(-32));
    // The records live on until the caller forgets them.
    assert!(c.holds(a) && c.holds(b));
}

#[test]
fn a_ring_or_notification_that_cannot_be_made_never_reaches_the_broker() {
    let mut c = client();
    c.transport.map_fail = Some(-12);
    assert_eq!(c.subscribe("a/#", Qos::Latest, 1), Err(-12));
    assert!(c.transport.requests.is_empty());
    assert!(c.ids().is_empty());
}

// -- Lifecycle ---------------------------------------------------------------

#[test]
fn ids_are_tracked_from_subscribe_to_unsubscribe() {
    let mut c = client();
    let a = subscribed(&mut c, Qos::Latest);
    let b = subscribed(&mut c, Qos::Buffered);
    assert_ne!(a, b);
    assert_eq!(c.ids(), vec![a, b]);
    let notify_a = c.notify_of(a).unwrap();

    assert_eq!(c.unsubscribe(a), Ok(()));
    assert!(!c.holds(a) && c.holds(b));
    assert!(c.transport.closed.contains(&notify_a));
    assert_eq!(c.transport.unmapped.len(), 1);
    assert_eq!(c.notify_handles().len(), 1);
    assert_eq!(c.unsubscribe(a), Err(-2), "a second unsubscribe");
    assert_eq!(c.drain(a, 1).error, Some(-2));
    assert!(!c.transport.subs.contains_key(&a.0));
}

#[test]
fn a_failed_unsubscribe_keeps_the_record_so_the_caller_can_retry() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Latest);
    let notify = c.notify_of(id).unwrap();
    c.transport
        .transport_fail
        .push_back((topics::METHOD_UNSUBSCRIBE, -110));
    assert_eq!(c.unsubscribe(id), Err(-110));
    assert!(
        c.holds(id),
        "the id is still ours: the broker still has the queue"
    );
    assert_eq!(c.notify_handles(), vec![notify], "and its ring");
    assert!(!c.transport.closed.contains(&notify));
    assert!(c.transport.subs.contains_key(&id.0));
    // A broker error field fails it the same way.
    c.transport.fail.push_back((topics::METHOD_UNSUBSCRIBE, 13));
    assert_eq!(c.unsubscribe(id), Err(-13));
    assert!(c.holds(id));
    // The retry goes through and then the id is gone everywhere.
    assert_eq!(c.unsubscribe(id), Ok(()));
    assert!(!c.holds(id));
    assert!(c.notify_handles().is_empty());
    assert!(c.transport.closed.contains(&notify));
    assert!(!c.transport.subs.contains_key(&id.0));
}

#[test]
fn a_subscription_the_broker_forgot_is_dropped_locally_as_a_success() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Latest);
    // The broker restarted: it answers "no such subscription".
    c.transport.subs.remove(&id.0);
    assert_eq!(c.unsubscribe(id), Ok(()));
    assert!(!c.holds(id));
    assert!(c.notify_handles().is_empty());
}

#[test]
fn the_drop_after_a_failed_unsubscribe_tries_once_more() {
    let shared = Shared(Rc::new(RefCell::new(Fake::new())));
    let fake = shared.0.clone();
    let mut c = Subscriber::with_transport(shared);
    let id = c.subscribe("a/#", Qos::Latest, 1).unwrap();
    fake.borrow_mut()
        .transport_fail
        .push_back((topics::METHOD_UNSUBSCRIBE, -110));
    assert_eq!(c.unsubscribe(id), Err(-110));
    drop(c);
    assert!(fake.borrow().subs.is_empty(), "the last attempt succeeded");
}

#[test]
fn a_repeated_id_from_the_broker_is_refused() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Latest);
    c.transport.next_id_for_test(id.0);
    assert_eq!(c.subscribe("b", Qos::Latest, 1), Err(-71));
    assert_eq!(c.ids(), vec![id]);
    // The refused one's ring and notification were let go.
    assert_eq!(c.transport.unmapped.len(), 1);
}

#[test]
fn reset_releases_rings_without_asking_the_broker() {
    let mut c = client();
    let id = subscribed(&mut c, Qos::Latest);
    let notify = c.notify_of(id).unwrap();
    let calls = c.transport.requests.len();
    c.reset();
    assert!(c.ids().is_empty());
    assert_eq!(c.transport.requests.len(), calls);
    assert_eq!(c.transport.closed, vec![notify]);
    assert_eq!(c.transport.unmapped.len(), 1);
}

#[test]
fn dropping_the_subscriber_unsubscribes_without_blocking() {
    let shared = Shared(Rc::new(RefCell::new(Fake::new())));
    let fake = shared.0.clone();
    let mut c = Subscriber::with_transport(shared);
    let id = c.subscribe("a/#", Qos::Latest, 1).unwrap();
    let notify = c.notify_of(id).unwrap();
    drop(c);
    let fake = fake.borrow();
    assert!(fake.subs.is_empty(), "the broker forgot the subscription");
    assert!(fake.closed.contains(&notify));
    assert_eq!(fake.unmapped.len(), 1);
    assert_eq!(
        fake.log.last(),
        Some(&(topics::METHOD_UNSUBSCRIBE, Deadline::Poll))
    );
}

#[test]
fn dropping_a_subscriber_never_waits_on_the_broker_even_when_it_fails() {
    // A window closing with several tabs open, the broker refusing one of
    // the unsubscribes: every call on the way out is a poll, never the
    // two-second bounded call an explicit `unsubscribe` makes.
    let shared = Shared(Rc::new(RefCell::new(Fake::new())));
    let fake = shared.0.clone();
    let mut c = Subscriber::with_transport(shared);
    for filter in ["a/#", "b/#", "c/#"] {
        c.subscribe(filter, Qos::Latest, 1).unwrap();
    }
    let before = fake.borrow().log.len();
    fake.borrow_mut()
        .fail
        .push_back((topics::METHOD_UNSUBSCRIBE, 13));
    drop(c);
    let fake = fake.borrow();
    let unsubscribes: Vec<_> = fake.log[before..]
        .iter()
        .filter(|(method, _)| *method == topics::METHOD_UNSUBSCRIBE)
        .collect();
    assert_eq!(unsubscribes.len(), 3, "one attempt per subscription");
    assert!(unsubscribes.iter().all(|(_, wait)| *wait == Deadline::Poll));
    assert_eq!(fake.closed.len(), 3, "every notification is closed");
    assert_eq!(fake.unmapped.len(), 3, "and every ring released");
}

// -- A failed subscribe and the signal end --------------------------------------

/// Subscribe once with the broker failing it as `fail` does; the handles the
/// client closed, and the notification pair it made (wait, signal).
fn failed_subscribe(fail: impl FnOnce(&mut Fake)) -> (Vec<u64>, (u64, u64)) {
    let mut c = client();
    fail(&mut c.transport);
    assert!(c.subscribe("a/#", Qos::Latest, 1).is_err());
    let pair = c
        .transport
        .signals
        .iter()
        .map(|(&signal, &wait)| (wait, signal))
        .next()
        .expect("a notification pair was made");
    (c.transport.closed.clone(), pair)
}

#[test]
fn a_subscribe_refused_before_queueing_closes_both_ends() {
    // `EAGAIN`: the broker's queue was full, nothing moved.
    let (closed, (wait, signal)) = failed_subscribe(|fake| {
        fake.transport_fail
            .push_back((topics::METHOD_SUBSCRIBE, -11))
    });
    assert!(closed.contains(&wait));
    assert!(closed.contains(&signal), "the kept signal end is closed");
}

#[test]
fn a_subscribe_that_timed_out_leaves_the_moved_signal_end_alone() {
    // `ETIMEDOUT`: queued, so the signal end went with the request and its
    // number may name another thread's handle by now.
    let (closed, (wait, signal)) = failed_subscribe(|fake| {
        fake.transport_fail
            .push_back((topics::METHOD_SUBSCRIBE, -110))
    });
    assert!(closed.contains(&wait));
    assert!(!closed.contains(&signal));
}

#[test]
fn a_subscribe_the_broker_refused_leaves_the_moved_signal_end_alone() {
    let (closed, (wait, signal)) =
        failed_subscribe(|fake| fake.fail.push_back((topics::METHOD_SUBSCRIBE, 13)));
    assert!(closed.contains(&wait));
    assert!(!closed.contains(&signal));
}
