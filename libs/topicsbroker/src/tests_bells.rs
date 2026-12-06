//! Doorbell tests: a bell rings once until its owner drains the queue, and a
//! reply that never reached the owner re-arms it so the feed cannot go
//! silent.

use alloc::vec;

use crate::tests::{app, publish, sub, B};
use crate::*;

#[test]
fn bells_ring_once_until_drained() {
    let mut broker = B::new();
    let id = sub(&mut broker, 1, "a", Qos::Latest);
    broker.set_bell(id, app(1), 3).unwrap();
    assert!(broker.bells_due().is_empty());
    publish(&mut broker, "a", 9, 1, false);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    assert!(broker.bells_due().is_empty());
    assert_eq!(broker.drop_bell(id), Some(3));
    assert_eq!(broker.drop_bell(id), None);
}

/// The owner's poll timed out in the kernel before the broker served it, so
/// the owner took it for "empty" and went back to its bell. The broker then
/// serves the stale request with the head event and the reply fails: the bell
/// must ring again or the subscription goes silent for good.
#[test]
fn a_missed_poll_whose_reply_failed_rings_the_bell_again() {
    let mut broker = B::new();
    let id = sub(&mut broker, 1, "a", Qos::Latest);
    broker.set_bell(id, app(1), 3).unwrap();
    publish(&mut broker, "a", 9, 1, false);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    // The stale poll finds the head event; its reply fails delivery, so
    // nothing is committed and the event stays queued.
    let Ok(Pulled::Head(index)) = broker.pull(id, app(1), true, Some(4)) else {
        panic!("expected the head event");
    };
    assert_eq!(broker.subscriptions[index].queued(), 1);
    // Without a re-arm the bell stays rung over a non-empty queue.
    assert!(broker.bells_due().is_empty());
    broker.unring(id);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    // The owner's next pull takes the same event, and an empty pull re-arms
    // the bell as before.
    assert!(matches!(
        broker.pull(id, app(1), true, None),
        Ok(Pulled::Head(_))
    ));
    let sequence = broker.subscriptions[index].peek().unwrap().sequence;
    broker.commit(id, sequence);
    assert_eq!(broker.pull(id, app(1), true, None), Ok(Pulled::Empty));
    publish(&mut broker, "a", 9, 1, false);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    // Unringing an unknown subscription is a no-op.
    broker.unring(99);
}

/// A parked pull whose wake failed delivery (its deadline passed while it
/// was parked): the event stays queued and the bell rings for it.
#[test]
fn a_failed_wake_leaves_the_bell_armed() {
    let mut broker = B::new();
    let id = sub(&mut broker, 1, "a", Qos::Latest);
    broker.set_bell(id, app(1), 3).unwrap();
    assert_eq!(broker.pull(id, app(1), false, Some(7)), Ok(Pulled::Parked));
    publish(&mut broker, "a", 9, 1, false);
    let wakes = broker.satisfy(|event| Some(event.sequence));
    assert_eq!(wakes.len(), 1);
    broker.unring(wakes[0].subscription);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
}
