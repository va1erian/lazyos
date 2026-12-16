//! The platform services' topics client: the one way a native program
//! publishes and subscribes (issue #169, `docs/client-api-plan.md` 3.5).
//!
//! Everything goes through `messengerd`'s central broker, so the kernel
//! policy gate, retained values, fanout and drop accounting live in one
//! place and `messengerctl topics` and the fabric viewers see every topic:
//!
//! * publishes wrap the raw bytes in one small parcel and send it through the
//!   generated [`topics_client`] client ([`Bus`] for a connection of one's own,
//!   [`Publisher`] for a supervisor that must never wait on the broker);
//! * a subscription is a broker-side id plus an event ring in this task's
//!   memory and a notification (`docs/architecture/event-rings-and-wait-sets.md`):
//!   the broker writes events into the ring, so reading one is no call at
//!   all, and signals the notification when the reader asked for a wake.
//!   A loop puts [`Subscription::notify`] in its wait set; a one-shot
//!   program parks with [`Subscription::recv`];
//! * a subscription implements the generated `topics::Events`, so
//!   `subscribe_<topic>` returns a typed stream whose `next` decodes the
//!   declared payload (no consumer decodes one by hand).

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

mod ring;

mod feed;
mod publisher;

pub use feed::Feed;
pub use publisher::Publisher;

use libmessenger::client::Deadline;
use libmessenger::envelope;
use messenger_generated::os_lazy_messenger_topics_v1 as wire;
use messenger_generated::topics;

use crate::messenger::topics_client::{self, lift};
use crate::messenger::{Endpoint, Error, Result};

pub use ring::Subscription;

/// One delivered event: its topic, the publisher's payload with the bus
/// envelope taken off, whether it replays a retained value, the broker's
/// sequence number and the publisher's kernel-stamped task slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// Topic the message was published on.
    pub topic: String,
    /// The publisher's own payload bytes.
    pub payload: Vec<u8>,
    /// Whether the event is a retained replay.
    pub retained: bool,
    /// Broker publish sequence.
    pub seq: u64,
    /// The publisher's task slot (kernel-stamped; slots are reused, so act
    /// on it while it is fresh).
    pub publisher: u64,
}

/// A connection to `messengerd`'s central broker.
pub struct Bus {
    /// Shared with the subscriptions it makes, so a subscription outlives
    /// the bus and the broker handle is released with the last of them.
    client: Rc<topics_client::Client>,
    /// What a subscribe may take; none uses the IDL's deadline.
    bound: Option<Deadline>,
}

impl Bus {
    /// The broker by one registry lookup, never a wait: a daemon loop tries
    /// again on its next pass.
    pub fn connect() -> Result<Bus> {
        Ok(Bus::new(topics_client::connect()?))
    }

    /// [`Bus::connect`] for a one-shot program that needs the broker and
    /// never tries again: waits the runtime's connect bound (10 s).
    pub fn connect_waiting() -> Result<Bus> {
        Ok(Bus::new(topics_client::connect_waiting()?))
    }

    /// Wrap an already-resolved broker endpoint.
    pub fn from_endpoint(endpoint: Endpoint) -> Bus {
        Bus::new(topics_client::client_of(endpoint))
    }

    fn new(client: topics_client::Client) -> Bus {
        Bus {
            client: Rc::new(client),
            bound: None,
        }
    }

    /// This bus with every subscribe bounded to `ticks`, for a supervisor
    /// that must not wait on a broker that stopped answering.
    pub fn bounded(mut self, ticks: u64) -> Bus {
        self.bound = Some(Deadline::ticks(ticks));
        self
    }

    /// The generated client, for a caller that speaks the raw interface
    /// (`messengerctl`'s hostile-input checks).
    pub fn client(&self) -> &topics_client::Client {
        &self.client
    }

    /// Publish raw payload bytes on `topic`; returns how many subscriptions
    /// matched. `retained` keeps the value for later subscribers.
    pub fn publish(&mut self, topic: &str, payload: &[u8], retained: bool) -> Result<u64> {
        self.publish_within(topic, payload, retained, wire::METHOD_PUBLISH_DEADLINE)
    }

    /// [`Bus::publish`] that gives up after `within` with `-ETIMEDOUT`, for a
    /// publisher such as `init` that must never stall on a broker that
    /// stopped answering.
    pub fn publish_within(
        &mut self,
        topic: &str,
        payload: &[u8],
        retained: bool,
        within: Deadline,
    ) -> Result<u64> {
        let wrapped = envelope::wrap(payload).map_err(Error::Parcel)?;
        self.client
            .publish_within(topic, &wrapped, retained, within)
            .map_err(lift)
    }

    /// Subscribe to `filter` with `latest` QoS; retained matching values are
    /// replayed by the broker.
    pub fn subscribe(&mut self, filter: &str) -> Result<Subscription> {
        self.subscribe_with_qos(filter, topics_client::Qos::Latest)
    }

    /// Subscribe to `filter` with an explicit QoS. Callers that cannot afford
    /// to lose events between polls (e.g. an audit feed) should use
    /// [`topics_client::Qos::Buffered`] instead of the default `latest` (one
    /// slot, overwritten on overflow).
    pub fn subscribe_with_qos(
        &mut self,
        filter: &str,
        qos: topics_client::Qos,
    ) -> Result<Subscription> {
        let within = self.bound.unwrap_or(wire::METHOD_SUBSCRIBE_DEADLINE);
        self.subscribe_within(filter, qos, within)
    }

    /// [`Bus::subscribe_with_qos`] that gives up after `within` with
    /// `-ETIMEDOUT`, for a caller such as a compositor that must not stall on
    /// a broker that stopped answering.
    pub fn subscribe_within(
        &mut self,
        filter: &str,
        qos: topics_client::Qos,
        within: Deadline,
    ) -> Result<Subscription> {
        let (code, depth) = (qos.code(), qos.depth());
        Subscription::open(Rc::clone(&self.client), filter, code, depth, within)
    }

    /// Subscribe asking for exactly `qos` and `depth`, unclamped, as a
    /// hostile client could: for the broker's self-tests, which check that
    /// the broker bounds what it is asked for.
    pub fn subscribe_unclamped(
        &mut self,
        filter: &str,
        qos: u32,
        depth: u32,
    ) -> Result<Subscription> {
        let within = self.bound.unwrap_or(wire::METHOD_SUBSCRIBE_DEADLINE);
        Subscription::open(Rc::clone(&self.client), filter, qos, depth, within)
    }

    /// List the topics the broker has seen, with live subscriber counts.
    pub fn list(&mut self) -> Result<Vec<topics_client::TopicInfo>> {
        self.client.list_topics().map_err(lift)
    }
}

impl topics::Publish for Bus {
    type Error = Error;

    /// Publish through the broker; this is exactly [`Bus::publish`], exposed
    /// as the transport the generated `publish_*` helpers call (issue #307).
    fn publish_topic(&mut self, topic: &str, payload: &[u8], retained: bool) -> Result<u64> {
        self.publish(topic, payload, retained)
    }
}

impl topics::Subscribe for Bus {
    type Error = Error;
    type Subscription = Subscription;

    /// Subscribe with the `qos` code from a generated topic declaration; an
    /// unknown code falls back to `latest`.
    fn subscribe_topic(&mut self, filter: &str, qos: u32) -> Result<Subscription> {
        let qos = topics_client::Qos::from_parts(qos, topics_client::Qos::MAX_DEPTH)
            .unwrap_or(topics_client::Qos::Latest);
        self.subscribe_with_qos(filter, qos)
    }
}

/// A ring record as an [`Event`], its payload taken out of the envelope. A
/// publisher outside the envelope (e.g. `messengerctl`'s self-test bodies) is
/// handed through unchanged ([`envelope::unwrap`]).
fn unwrap_event(record: &eventring::Record) -> Event {
    Event {
        payload: envelope::unwrap(record.payload),
        topic: String::from(record.topic),
        retained: record.flags & eventring::FLAG_RETAINED != 0,
        seq: record.sequence,
        publisher: record.publisher,
    }
}
