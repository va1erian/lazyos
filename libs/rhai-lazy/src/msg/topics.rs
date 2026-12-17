//! Topics from Rhai: `msg::publish`, `msg::subscribe` and the `Subscription`
//! value, on top of the broker's own interface (`os.lazy.messenger.topics.v1`,
//! served by `messengerd`). The broker is called through [`Service`], so this
//! module adds no wire code of its own.
//!
//! Payloads of a *declared* topic (`topic "..." : Type` in an IDL file) are
//! encoded from and decoded to Rhai values with the declared type; any other
//! topic carries raw bytes (a blob, or a string's UTF-8 bytes).
//!
//! On the broker every payload travels inside the platform's one-field
//! wrapper parcel ([`wrap`]/[`unwrap`]), exactly as the native services'
//! `central::Bus` (`user/src/central.rs`) writes and reads it, so a script
//! sees `confd`'s change events and a native subscriber sees a script's.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};

use alloc::vec::Vec;

use core::cell::RefCell;

use rhai::{Blob, Dynamic, ImmutableString, Map, INT};

use super::bus::{TopicEvent, TopicStream, Wait};
use super::codec;
use super::runloop::SourceKind;
use super::schema::{self, Topic};
use super::service::{script_error, Fabric, Fallible, Service};

/// The broker's interface.
pub const BROKER: &str = "os.lazy.messenger.topics.v1";
/// The broker's `Qos` names, in wire order.
pub const QOS: [&str; 2] = ["latest", "buffered"];
/// Queue depth for `buffered` when the script does not choose one.
pub const DEFAULT_DEPTH: u32 = 16;

/// Wrap payload bytes in the broker's envelope, the way `central::Bus::publish`
/// does (`libmessenger::envelope`).
pub fn wrap(payload: &[u8]) -> Fallible<Vec<u8>> {
    libmessenger::envelope::wrap(payload).map_err(|e| script_error(e.message()))
}

/// The payload inside an envelope; anything else (another publisher's own
/// parcel, raw bytes) is handed through unchanged (`libmessenger::envelope`).
pub fn unwrap(event_payload: &[u8]) -> Vec<u8> {
    libmessenger::envelope::unwrap(event_payload)
}

fn broker(fabric: &Rc<Fabric>) -> Fallible<Service> {
    Service::connect(fabric.clone(), BROKER, None)
}

/// The declared topic a concrete name or filter falls under, if any.
fn declared(topic: &str) -> Option<(&'static schema::Interface, &'static Topic)> {
    schema::declared_topic(topic)
}

/// A live subscription. Cheap to clone; every clone reads the same stream
/// (its event ring), which closes with the last clone.
#[derive(Clone)]
pub struct Subscription {
    pub(crate) id: INT,
    pub(crate) filter: String,
    pub(crate) qos: u32,
    pub(crate) broker: Service,
    stream: Rc<RefCell<Box<dyn TopicStream>>>,
}

impl core::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "Subscription({} #{} {})",
            self.filter,
            self.id,
            QOS[self.qos as usize % QOS.len()]
        )
    }
}

/// `#{ qos: "buffered", depth: 32 }` -> (qos index, depth); missing keys take
/// the declared topic's QoS (else `buffered`) and [`DEFAULT_DEPTH`].
fn options(filter: &str, opts: &Map) -> Fallible<(u32, u32)> {
    if let Some(key) = opts.keys().find(|k| *k != "qos" && *k != "depth") {
        return Err(script_error(format!(
            "msg::subscribe: unknown option `{key}` (qos, depth)"
        )));
    }
    let qos = match opts.get("qos") {
        Some(name) => {
            let name = name.to_string();
            QOS.iter().position(|q| *q == name).ok_or_else(|| {
                script_error(format!(
                    "msg::subscribe: qos `{name}` is not one of {}",
                    QOS.join(", ")
                ))
            })? as u32
        }
        None => declared(filter).map_or(1, |(_, t)| t.qos),
    };
    let depth = match opts.get("depth") {
        Some(depth) => {
            let n = depth
                .as_int()
                .map_err(|_| script_error("msg::subscribe: depth must be an integer"))?;
            u32::try_from(n)
                .ok()
                .filter(|d| (1..=64).contains(d))
                .ok_or_else(|| script_error("msg::subscribe: depth must be 1..=64"))?
        }
        None => DEFAULT_DEPTH,
    };
    Ok((qos, depth))
}

/// `msg::subscribe(filter[, options])`.
pub fn subscribe(fabric: &Rc<Fabric>, filter: &str, opts: &Map) -> Fallible<Subscription> {
    let (qos, depth) = options(filter, opts)?;
    let broker = broker(fabric)?;
    let (id, stream) = fabric
        .with_endpoint(&broker.name, |endpoint| {
            fabric.bus().subscribe(endpoint, filter, qos, depth)
        })
        .map_err(|e| script_error(format!("msg::subscribe: {filter}: {e}")))?;
    Ok(Subscription {
        id: id as INT,
        filter: filter.into(),
        qos,
        broker,
        stream: Rc::new(RefCell::new(stream)),
    })
}

/// The bytes a topic carries for `value`.
fn payload_bytes(topic: &str, value: &Dynamic) -> Fallible<Blob> {
    if let Some((iface, decl)) = declared(topic) {
        return codec::encode_payload(iface, decl.payload, value)
            .map_err(|e| script_error(format!("msg::publish: {topic}: {e}")));
    }
    if let Some(blob) = value.read_lock::<Blob>() {
        return Ok(blob.clone());
    }
    if let Some(text) = value.read_lock::<ImmutableString>() {
        return Ok(text.as_bytes().into());
    }
    Err(script_error(format!(
        "msg::publish: {topic} is not a declared topic, so its payload must be a blob or string (got {})",
        value.type_name()
    )))
}

/// `msg::publish(topic, value[, retained])`: the number of subscriptions the
/// event reached. `retained` defaults to the declaration (else `false`).
pub fn publish(
    fabric: &Rc<Fabric>,
    topic: &str,
    value: &Dynamic,
    retained: Option<bool>,
) -> Fallible<INT> {
    let bytes = payload_bytes(topic, value)?;
    let retained = retained.unwrap_or_else(|| declared(topic).is_some_and(|(_, t)| t.retained));
    let args = Dynamic::from_array(alloc::vec![
        Dynamic::from(String::from(topic)),
        Dynamic::from_blob(wrap(&bytes)?),
        Dynamic::from_bool(retained),
    ]);
    broker(fabric)?
        .invoke("Publish", args)?
        .as_int()
        .map_err(script_error)
}

/// An event as a script sees it: the metadata, the decoded `payload` (raw
/// bytes for an undeclared topic) and the raw `bytes`.
fn event_map(event: TopicEvent) -> Fallible<Dynamic> {
    let mut map = Map::new();
    map.insert("topic".into(), Dynamic::from(event.topic.clone()));
    map.insert("retained".into(), Dynamic::from_bool(event.retained));
    map.insert("sequence".into(), Dynamic::from_int(event.sequence as INT));
    map.insert(
        "publisher".into(),
        Dynamic::from_int(event.publisher as INT),
    );
    let topic = event.topic;
    let bytes = unwrap(&event.payload);
    let payload = match declared(&topic) {
        Some((iface, decl)) => codec::decode_payload(iface, decl.payload, &bytes)
            .map_err(|e| script_error(format!("msg: event on {topic}: {e}")))?,
        None => Dynamic::from_blob(bytes.clone()),
    };
    map.insert("payload".into(), payload);
    map.insert("bytes".into(), Dynamic::from_blob(bytes));
    Ok(Dynamic::from_map(map))
}

impl Subscription {
    /// The next event, waiting as `wait` allows; `()`
    /// when none arrived in time.
    pub fn next(&self, wait: Wait) -> Fallible<Dynamic> {
        let event = self
            .stream
            .borrow_mut()
            .next(wait)
            .map_err(|e| script_error(format!("msg: {}: {e}", self.filter)))?;
        match event {
            Some(event) => event_map(event),
            None => Ok(Dynamic::UNIT),
        }
    }

    /// Drop the subscription; later publishes stop matching it, and a handler
    /// registered with `msg::on` stops running.
    pub fn close(&self) -> Fallible<()> {
        self.broker.fabric.sources.borrow_mut().retain(|source| {
            !matches!(&source.kind, SourceKind::Topic { subscription, .. } if subscription.id == self.id)
        });
        self.broker
            .invoke("Unsubscribe", Dynamic::from_int(self.id))
            .map(|_| ())
    }
}
