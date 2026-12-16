//! A model [`Sink`] for the host tests: a ring of whole events with the
//! arm, stall and liveness flags of the real one, shared with the test so it
//! can play the subscriber.

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use core::cell::RefCell;
use messenger_generated::os_lazy_messenger_topics_v1::Event;

use crate::{Broker, Client, Filter, Push, Qos, Refusal, Sink};

/// The subscriber's side of a [`Fake`] ring.
#[derive(Default)]
pub(crate) struct Ring {
    /// Events the ring holds at most; 0 keeps everything in the broker.
    pub capacity: usize,
    /// Payloads longer than this are `TooLong`.
    pub max_payload: usize,
    pub events: VecDeque<Event>,
    pub armed: bool,
    pub stalled: bool,
    /// The subscriber still holds the notification.
    pub alive: bool,
    /// The subscriber scribbled on the ring.
    pub corrupt: bool,
    /// Wakes delivered.
    pub signals: u32,
}

/// A sink whose ring the test reads through the shared handle.
#[derive(Clone)]
pub(crate) struct Fake(pub Rc<RefCell<Ring>>);

impl Fake {
    /// A live ring holding at most `capacity` events.
    pub(crate) fn with_capacity(capacity: usize) -> Fake {
        Fake(Rc::new(RefCell::new(Ring {
            capacity,
            max_payload: usize::MAX,
            alive: true,
            ..Ring::default()
        })))
    }

    /// Read everything, as a subscriber that drains and arms.
    pub(crate) fn drain(&self) -> VecDeque<Event> {
        let mut ring = self.0.borrow_mut();
        ring.armed = true;
        core::mem::take(&mut ring.events)
    }
}

impl Sink for Fake {
    fn push(&mut self, event: &Event) -> Push {
        let mut ring = self.0.borrow_mut();
        if ring.corrupt {
            Push::Dead
        } else if event.payload.len() > ring.max_payload {
            Push::TooLong
        } else if ring.events.len() >= ring.capacity {
            Push::Full
        } else {
            ring.events.push_back(event.clone());
            Push::Placed
        }
    }

    fn is_empty(&mut self) -> Option<bool> {
        let ring = self.0.borrow();
        (!ring.corrupt).then_some(ring.events.is_empty())
    }

    fn take_armed(&mut self) -> bool {
        core::mem::take(&mut self.0.borrow_mut().armed)
    }

    fn stall(&mut self) -> bool {
        !core::mem::replace(&mut self.0.borrow_mut().stalled, true)
    }

    fn signal(&mut self) -> bool {
        let mut ring = self.0.borrow_mut();
        ring.signals += 1;
        ring.alive
    }

    fn alive(&mut self) -> bool {
        self.0.borrow().alive
    }
}

impl Broker<Fake> {
    /// Subscribe with a ring that keeps every event in the broker (capacity
    /// 0), the shape most queue and budget tests want.
    pub(crate) fn try_sub(
        &mut self,
        client: Client,
        filter: Filter,
        qos: Qos,
    ) -> Result<u64, Refusal> {
        self.subscribe(client, filter, qos, Fake::with_capacity(0))
            .map_err(|(why, _)| why)
    }

    /// The fake ring behind subscription `id`.
    pub(crate) fn ring(&self, id: u64) -> Fake {
        let sub = self.subscriptions.iter().find(|s| s.id == id);
        sub.expect("subscription").sink.clone()
    }
}
