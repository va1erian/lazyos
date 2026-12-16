//! The topic broker of the test fabric: `os.lazy.messenger.topics.v1` with the
//! real broker's QoS rules (`libs/topicsbroker`): latest keeps one event,
//! buffered `depth`; retained values are replayed to a new subscription.

use std::collections::VecDeque;
use std::rc::{Rc, Weak};

use rhai::{Blob, Dynamic, Map};
use rhai_lazy::msg::{schema, BusError, TopicEvent, TopicStream, Wait};

use super::bus::{idle_error, FakeBus, Owner, Reply};

#[derive(Clone, Debug)]
pub struct Ev {
    pub topic: String,
    pub publisher: u64,
    pub sequence: u64,
    pub retained: bool,
    pub payload: Vec<u8>,
}

#[derive(Default)]
struct Sub {
    id: u64,
    filter: String,
    qos: u32,
    depth: u32,
    queue: VecDeque<Ev>,
    matched: u64,
    delivered: u64,
    drops: u64,
}

impl Sub {
    fn enqueue(&mut self, ev: Ev) {
        self.matched += 1;
        let depth = if self.qos == 0 { 1 } else { self.depth.max(1) };
        while self.queue.len() >= depth as usize {
            self.queue.pop_front();
            self.drops += 1;
        }
        self.queue.push_back(ev);
    }

    fn head(&self) -> Option<&Ev> {
        self.queue.front()
    }

    fn queued(&self) -> u64 {
        self.queue.len() as u64
    }

    /// The head reached the subscriber: retire it.
    fn commit(&mut self) {
        self.delivered += 1;
        self.queue.pop_front();
    }
}

/// The broker's state.
#[derive(Default)]
pub struct Broker {
    subs: Vec<Sub>,
    retained: Vec<Ev>,
    seen: Vec<String>,
    sequence: u64,
    next_id: u64,
}

impl Broker {
    /// Publish `payload` (already in the broker's envelope) as `publisher`;
    /// returns how many subscriptions it reached.
    pub fn publish(
        &mut self,
        topic: &str,
        payload: Vec<u8>,
        retained: bool,
        publisher: u64,
    ) -> u64 {
        self.sequence += 1;
        let ev = Ev {
            topic: topic.to_string(),
            publisher,
            sequence: self.sequence,
            retained,
            payload,
        };
        if !self.seen.iter().any(|t| t == topic) {
            self.seen.push(topic.to_string());
        }
        if retained {
            self.retained.retain(|e| e.topic != topic);
            self.retained.push(ev.clone());
        }
        let mut reached = 0;
        for sub in &mut self.subs {
            if schema::topic_matches(&sub.filter, topic) {
                sub.enqueue(ev.clone());
                reached += 1;
            }
        }
        reached
    }

    fn subscribe(&mut self, filter: &str, qos: u32, depth: u32) -> u64 {
        self.next_id += 1;
        let mut sub = Sub {
            id: self.next_id,
            filter: filter.to_string(),
            qos,
            depth: depth.clamp(1, 64),
            ..Sub::default()
        };
        for ev in self
            .retained
            .iter()
            .filter(|e| schema::topic_matches(filter, &e.topic))
        {
            sub.enqueue(ev.clone());
        }
        let id = sub.id;
        self.subs.push(sub);
        id
    }
}

/// A new subscription and its stream (the `Subscribe` the script's
/// `msg::subscribe` makes on the real fabric, with its event ring).
pub(super) fn open(
    bus: &Weak<FakeBus>,
    filter: &str,
    qos: u32,
    depth: u32,
) -> Result<(u64, Box<dyn TopicStream>), BusError> {
    // The real broker refuses a QoS code it does not know.
    if qos as usize >= rhai_lazy::msg::topics::QOS.len() {
        return Err(BusError {
            code: -22,
            message: "unknown qos".into(),
        });
    }
    let fabric = bus.upgrade().ok_or_else(|| BusError::errno(-32))?;
    let id = fabric.broker.borrow_mut().subscribe(filter, qos, depth);
    let stream = Stream {
        bus: bus.clone(),
        id,
    };
    Ok((id, Box::new(stream)))
}

/// A subscription's stream: its queue at the broker. An empty read that may
/// wait advances the clock by its timeout while the scenario has more to
/// do, and ends the script once it is spent.
struct Stream {
    bus: Weak<FakeBus>,
    id: u64,
}

impl TopicStream for Stream {
    fn next(&mut self, wait: Wait) -> Result<Option<TopicEvent>, BusError> {
        let bus = self.bus.upgrade().ok_or_else(|| BusError::errno(-32))?;
        {
            let mut broker = bus.broker.borrow_mut();
            let sub = broker
                .subs
                .iter_mut()
                .find(|s| s.id == self.id)
                .ok_or_else(|| BusError::errno(-32))?;
            if let Some(ev) = sub.head().cloned() {
                sub.commit();
                return Ok(Some(TopicEvent {
                    topic: ev.topic,
                    retained: ev.retained,
                    sequence: ev.sequence,
                    publisher: ev.publisher,
                    payload: ev.payload,
                }));
            }
        }
        if !bus.idle() {
            return Err(idle_error());
        }
        bus.clock.set(bus.clock.get() + wait.millis());
        Ok(None)
    }
}

fn int(map: &Map, key: &str) -> i64 {
    map.get(key).and_then(|v| v.as_int().ok()).unwrap_or(0)
}

fn text(map: &Map, key: &str) -> String {
    map.get(key).map(|v| v.to_string()).unwrap_or_default()
}

/// Install the broker as `os.lazy.messenger.topics`.
pub fn install(bus: &Rc<FakeBus>) {
    bus.serve(
        "os.lazy.messenger.topics",
        "os.lazy.messenger.topics.v1",
        Owner::default(),
        |bus, req| -> Reply {
            let mut broker = bus.broker.borrow_mut();
            let mut out = Map::new();
            match req.method.name {
                "Publish" => {
                    let payload = req
                        .args
                        .get("payload")
                        .and_then(|p| p.clone().try_cast::<Blob>())
                        .unwrap_or_default();
                    let topic = text(&req.args, "topic");
                    let retained = req
                        .args
                        .get("retained")
                        .and_then(|r| r.as_bool().ok())
                        .unwrap_or(false);
                    let n = broker.publish(&topic, payload, retained, 7);
                    out.insert("matched".into(), Dynamic::from_int(n as i64));
                }
                "Unsubscribe" => {
                    let id = int(&req.args, "subscription") as u64;
                    broker.subs.retain(|s| s.id != id);
                }
                "ListTopics" => {
                    let rows: Vec<Dynamic> = broker
                        .seen
                        .iter()
                        .map(|t| {
                            let mut row = Map::new();
                            row.insert("topic".into(), Dynamic::from(t.clone()));
                            let n = broker
                                .subs
                                .iter()
                                .filter(|s| schema::topic_matches(&s.filter, t))
                                .count();
                            row.insert("subscribers".into(), Dynamic::from_int(n as i64));
                            let ret = broker.retained.iter().any(|e| &e.topic == t);
                            row.insert("retained".into(), Dynamic::from_bool(ret));
                            Dynamic::from_map(row)
                        })
                        .collect();
                    out.insert("topics".into(), Dynamic::from_array(rows));
                }
                "Stats" => {
                    let id = int(&req.args, "subscription") as u64;
                    let Some(sub) = broker.subs.iter().find(|s| s.id == id) else {
                        return Err((2, "no such subscription".into()));
                    };
                    let mut stats = Map::new();
                    stats.insert("qos".into(), Dynamic::from_int(sub.qos.into()));
                    stats.insert("depth".into(), Dynamic::from_int(sub.depth.into()));
                    stats.insert("queued".into(), Dynamic::from_int(sub.queued() as i64));
                    stats.insert("delivered".into(), Dynamic::from_int(sub.delivered as i64));
                    stats.insert("matched".into(), Dynamic::from_int(sub.matched as i64));
                    stats.insert("drops".into(), Dynamic::from_int(sub.drops as i64));
                    out.insert("stats".into(), Dynamic::from_map(stats));
                }
                _ => {}
            }
            Ok(out)
        },
    );
}
