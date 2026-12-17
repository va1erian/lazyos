//! The per-thread set's bookkeeping against a scripted kernel.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use lazyos_sys::msg::{Ready, HANGUP, READABLE};

use super::{Item, Kernel, Set, Woke};

/// What the scripted kernel saw and will answer.
#[derive(Default)]
struct Script {
    created: usize,
    closed: Vec<u64>,
    held: BTreeSet<Item>,
    adds: usize,
    removes: usize,
    refuse: BTreeSet<Item>,
    /// The next wait's answer: item and its events.
    answer: Vec<(Item, u32)>,
}

#[derive(Clone, Default)]
struct Fake(Rc<RefCell<Script>>);

impl Kernel for Fake {
    fn create(&mut self) -> Result<u64, i64> {
        self.0.borrow_mut().created += 1;
        Ok(7)
    }

    fn add(&mut self, _set: u64, item: Item) -> Result<(), i64> {
        let mut script = self.0.borrow_mut();
        if script.refuse.contains(&item) {
            return Err(-2);
        }
        assert!(script.held.insert(item), "{item:?} added twice");
        script.adds += 1;
        Ok(())
    }

    fn remove(&mut self, _set: u64, item: Item) {
        let mut script = self.0.borrow_mut();
        assert!(script.held.remove(&item), "{item:?} removed but not held");
        script.removes += 1;
    }

    fn wait(&mut self, _set: u64, out: &mut [Ready], _: Option<u64>) -> Result<usize, i64> {
        let answer = std::mem::take(&mut self.0.borrow_mut().answer);
        for (slot, (item, events)) in out.iter_mut().zip(&answer) {
            slot.token = item.token();
            slot.events = *events;
        }
        Ok(answer.len().min(out.len()))
    }

    fn close(&mut self, set: u64) {
        self.0.borrow_mut().closed.push(set);
    }
}

fn set() -> (Set<Fake>, Rc<RefCell<Script>>) {
    let fake = Fake::default();
    let script = fake.0.clone();
    (Set::new(fake), script)
}

#[test]
fn tokens_round_trip_every_kind() {
    for item in [Item::Endpoint(0), Item::Notify(1535), Item::Fd(u32::MAX)] {
        assert_eq!(Item::from_token(item.token()), Some(item));
    }
    assert_eq!(Item::from_token(0), None);
}

#[test]
fn an_unchanged_park_adds_and_removes_nothing() {
    let (mut set, script) = set();
    let items = [Item::Endpoint(3), Item::Notify(9), Item::Fd(4)];
    set.park(&items, None).unwrap();
    assert_eq!(script.borrow().adds, 3);
    set.park(&[Item::Fd(4), Item::Endpoint(3), Item::Notify(9)], None)
        .unwrap();
    let script = script.borrow();
    assert_eq!((script.created, script.adds, script.removes), (1, 3, 0));
}

#[test]
fn a_park_holds_exactly_what_it_is_given() {
    let (mut set, script) = set();
    set.park(&[Item::Endpoint(3), Item::Notify(9)], None)
        .unwrap();
    set.park(&[Item::Notify(9), Item::Fd(5), Item::Fd(5)], None)
        .unwrap();
    assert_eq!(set.members(), &[Item::Notify(9), Item::Fd(5)]);
    let script = script.borrow();
    assert_eq!(
        script.held,
        [Item::Notify(9), Item::Fd(5)].into_iter().collect()
    );
    assert_eq!(script.removes, 1);
}

#[test]
fn ready_items_are_reported_and_a_hangup_leaves_the_set() {
    let (mut set, script) = set();
    let items = [Item::Endpoint(3), Item::Endpoint(4)];
    set.park(&items, None).unwrap();
    script.borrow_mut().answer = vec![
        (Item::Endpoint(3), READABLE),
        (Item::Endpoint(4), READABLE | HANGUP),
    ];
    let parked = set.park(&items, None).unwrap();
    assert_eq!(
        parked.woke,
        vec![
            Woke {
                item: Item::Endpoint(3),
                hangup: false
            },
            Woke {
                item: Item::Endpoint(4),
                hangup: true
            },
        ]
    );
    assert_eq!(set.members(), &[Item::Endpoint(3)]);
    // Still named: added again, so a reused number is watched afresh.
    set.park(&items, None).unwrap();
    assert!(script.borrow().held.contains(&Item::Endpoint(4)));
}

#[test]
fn a_refused_item_is_reported_and_asked_for_again() {
    let (mut set, script) = set();
    script.borrow_mut().refuse.insert(Item::Fd(9));
    let parked = set.park(&[Item::Fd(9), Item::Notify(1)], None).unwrap();
    assert_eq!(parked.refused, vec![Item::Fd(9)]);
    assert_eq!(set.members(), &[Item::Notify(1)]);
    script.borrow_mut().refuse.clear();
    let parked = set.park(&[Item::Fd(9), Item::Notify(1)], None).unwrap();
    assert!(parked.refused.is_empty());
    assert!(set.members().contains(&Item::Fd(9)));
}

#[test]
fn a_forgotten_item_is_added_afresh() {
    let (mut set, script) = set();
    set.park(&[Item::Fd(4)], None).unwrap();
    set.forget(Item::Fd(4));
    set.forget(Item::Fd(5));
    assert!(set.members().is_empty());
    set.park(&[Item::Fd(4)], None).unwrap();
    let script = script.borrow();
    assert_eq!((script.adds, script.removes), (2, 1));
}

#[test]
fn the_set_closes_with_its_owner() {
    let (mut set, script) = set();
    set.park(&[Item::Notify(1)], None).unwrap();
    drop(set);
    assert_eq!(script.borrow().closed, vec![7]);
}
