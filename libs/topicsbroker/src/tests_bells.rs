//! Doorbell tests: a bell rings once until its owner drains the queue, and a
//! reply that never reached the owner re-arms it so the feed cannot go
//! silent.

use alloc::vec;

use crate::tests::{app, publish, sub, B};
use crate::*;

/// A client of slot `n` under a uid of its own: another queue quota than
/// [`app`]'s (which all share uid 1000).
fn stranger(n: u64) -> Client {
    Client::new(
        n,
        Tenant::App {
            label: n as u32,
            uid: 2000 + n as u32,
            session: 1,
        },
    )
}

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

/// A parked pull leaves its bell unrung, so a wake that fails delivery is
/// rung for at the end of the turn (what `messengerd` relies on instead of
/// re-arming a failed wake).
#[test]
fn a_parked_pull_leaves_the_bell_unrung() {
    let mut broker = B::new();
    let id = sub(&mut broker, 1, "a", Qos::Latest);
    broker.set_bell(id, app(1), 3).unwrap();
    broker.subscriptions[0].rung = true;
    assert_eq!(broker.pull(id, app(1), false, Some(7)), Ok(Pulled::Parked));
    assert!(!broker.subscriptions[0].rung);
    publish(&mut broker, "a", 9, 1, false);
    assert_eq!(broker.satisfy(|event| Some(event.sequence)).len(), 1);
    // The wake failed: nothing committed, and the bell rings for the event.
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
}

/// A head reply refused for a reason that may repeat (the owner over its
/// queue quota): the bell is not rung again in that turn, which could loop,
/// but at the next matching publish.
#[test]
fn a_refused_reply_rearms_the_bell_at_the_next_publish() {
    let mut broker = B::new();
    let id = sub(&mut broker, 1, "a", Qos::Buffered(8));
    let other = sub(&mut broker, 2, "b", Qos::Latest);
    broker.set_bell(id, app(1), 3).unwrap();
    publish(&mut broker, "a", 9, 1, false);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    assert!(matches!(
        broker.pull(id, app(1), true, Some(4)),
        Ok(Pulled::Head(_))
    ));
    broker.unring_later(id);
    assert!(broker.bells_due().is_empty(), "not in the same turn");
    // A publish this subscription does not match leaves it alone.
    publish(&mut broker, "b", 9, 1, false);
    assert!(broker.bells_due().is_empty());
    assert_eq!(broker.subscriptions[1].id, other);
    // One it matches re-arms it, once.
    publish(&mut broker, "a", 9, 1, false);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    publish(&mut broker, "a", 9, 1, false);
    assert!(broker.bells_due().is_empty());
    broker.unring_later(99);
}

/// ... or at the next request from another client, so a rarely published
/// topic is not stranded; the owner's own requests never re-arm it.
#[test]
fn a_refused_reply_rearms_the_bell_on_another_clients_turn() {
    let mut broker = B::new();
    let id = sub(&mut broker, 1, "a", Qos::Buffered(8));
    broker.set_bell(id, app(1), 3).unwrap();
    publish(&mut broker, "a", 9, 1, false);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    assert!(matches!(
        broker.pull(id, app(1), true, Some(4)),
        Ok(Pulled::Head(_))
    ));
    broker.unring_later(id);
    broker.rearm_deferred(app(1), false);
    assert!(broker.bells_due().is_empty(), "not on its owner's own turn");
    broker.rearm_deferred(stranger(2), false);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    // Once only.
    broker.rearm_deferred(stranger(2), false);
    assert!(broker.bells_due().is_empty());
}

/// Two subscribers over their queue quotas (of two uids here, so only the
/// refused-turn guard keeps them apart): each one's refused turn must not
/// re-ring the other, or they would ping-pong for as long as the quotas
/// stay full. A turn that went through re-arms both.
#[test]
fn refused_turns_do_not_rearm_each_other() {
    let mut broker = B::new();
    let filter = crate::tests::filter;
    let first = broker
        .subscribe(stranger(1), filter("a"), Qos::Buffered(8))
        .unwrap();
    let second = broker
        .subscribe(stranger(2), filter("a"), Qos::Buffered(8))
        .unwrap();
    broker.set_bell(first, stranger(1), 3).unwrap();
    broker.set_bell(second, stranger(2), 4).unwrap();
    publish(&mut broker, "a", 9, 1, false);
    assert_eq!(broker.bells_due(), vec![(first, 3), (second, 4)]);
    // Both owners pull and both replies are refused.
    for (id, owner) in [(first, 1), (second, 2)] {
        assert!(matches!(
            broker.pull(id, stranger(owner), true, Some(5)),
            Ok(Pulled::Head(_))
        ));
        broker.unring_later(id);
    }
    broker.rearm_deferred(stranger(2), true);
    assert!(broker.bells_due().is_empty(), "owner 2's refused turn");
    broker.rearm_deferred(stranger(1), true);
    assert!(broker.bells_due().is_empty(), "owner 1's refused turn");
    broker.rearm_deferred(stranger(3), false);
    assert_eq!(broker.bells_due(), vec![(first, 3), (second, 4)]);
}

/// Another task of the owner's uid (an empty poll, a parked pull: a turn
/// that goes through while the uid is over quota) does not re-arm its
/// deferred bell, whatever its slot or tenant; a client of another uid
/// does.
#[test]
fn a_turn_of_the_owners_uid_does_not_rearm() {
    let task = |slot: u64, label: u32| Client::from_stamp(label, 1000, 1, slot);
    let mut broker = B::new();
    let id = broker
        .subscribe(task(1, 7), crate::tests::filter("a"), Qos::Buffered(8))
        .unwrap();
    broker.set_bell(id, task(1, 7), 3).unwrap();
    publish(&mut broker, "a", 9, 1, false);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    broker.unring_later(id);
    // The same app on another thread, and another app of the same uid.
    broker.rearm_deferred(task(2, 7), false);
    broker.rearm_deferred(task(3, 8), false);
    // A platform task (no label, no session) of the same uid.
    broker.rearm_deferred(Client::from_stamp(0, 1000, 0, 4), false);
    assert!(broker.bells_due().is_empty());
    // A platform task of another uid is another quota.
    broker.rearm_deferred(Client::from_stamp(0, 5, 0, 6), false);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
}

/// A pull that finds the queue empty re-arms the bell and drops a deferred
/// re-arm, which a later turn must not act on.
#[test]
fn an_empty_pull_clears_a_deferred_rearm() {
    let mut broker = B::new();
    let id = sub(&mut broker, 1, "a", Qos::Latest);
    broker.unring_later(id);
    assert_eq!(broker.pull(id, app(1), true, None), Ok(Pulled::Empty));
    assert!(!broker.subscriptions[0].rearm);
}

/// The time fallback re-arms a deferred bell whatever the traffic, and a bell
/// that rang meanwhile is not re-armed again by its stale note.
#[test]
fn a_deferred_rearm_has_a_time_fallback_and_rings_once() {
    let mut broker = B::new();
    let owner = Client::from_stamp(7, 1000, 1, 1);
    let id = broker
        .subscribe(owner, crate::tests::filter("a"), Qos::Buffered(8))
        .unwrap();
    broker.set_bell(id, owner, 3).unwrap();
    publish(&mut broker, "a", 9, 1, false);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    broker.unring_later(id);
    assert!(broker.has_deferred());
    broker.rearm_all_deferred();
    assert!(!broker.has_deferred());
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    // Deferred again, then a vanished caller re-arms it at once: once it
    // rang, a stranger's turn must not ring it a second time.
    broker.unring_later(id);
    broker.unring(id);
    assert_eq!(broker.bells_due(), vec![(id, 3)]);
    broker.rearm_deferred(Client::from_stamp(0, 5, 0, 6), false);
    assert!(broker.bells_due().is_empty());
}

/// Ownership is the slot and the tenant; the stamped uid only groups quotas.
#[test]
fn ownership_ignores_the_uid() {
    let mut broker = B::new();
    let id = sub(&mut broker, 1, "a", Qos::Latest);
    let stamped = Client {
        uid: None,
        ..app(1)
    };
    assert!(broker.set_bell(id, stamped, 3).is_ok());
}
