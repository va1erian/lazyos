//! Topics request handling: the broker's `Server` (policy checks, the tables)
//! behind the generated `dispatch`, and the end of each turn, which writes
//! queued events into the subscribers' rings and wakes those that asked
//! before the reply goes out.

use alloc::string::String;
use alloc::vec::Vec;
use libmessenger::server::{Caller, Fault};
use messenger_generated::os_lazy_messenger_topics_v1 as generated;
use user::messenger::{self, errno, topics_client};

use topicsbroker::{Client, Filter, Refusal};

use super::filter::{
    holds_nic_name, is_system_topic, may_publish_system, nic_link_ifname, valid_topic,
};
use super::reply::{self, Reply};
use super::sink::RingSink;

/// The broker's tables, delivering through each subscriber's ring.
pub(super) type Broker = topicsbroker::Broker<RingSink>;

/// A refusal with the broker's errno-style code and its friendly text.
fn refuse(code: i64) -> Fault {
    Fault::from(messenger::Error::Topics(code))
}

/// The errno-style code of a broker refusal.
fn refusal(why: Refusal) -> Fault {
    refuse(match why {
        Refusal::NoRoom => errno::ENOMEM,
        Refusal::Busy => errno::EAGAIN,
        Refusal::NotFound => errno::ENOENT,
        Refusal::NotOwner => errno::EPERM,
        Refusal::Invalid => errno::EINVAL,
    })
}

/// Who the kernel's stamp says sent a request: its slot, which alone decides
/// who may touch a subscription, and its tenant, which every budget is
/// charged to. A tenant is a platform task (no label and no login session,
/// the rule the kernel uses for the `WaitFor` reserve; the larger system
/// budget) or an app, all of whose threads and processes in one session share
/// one budget (`topicsbroker::Tenant`).
fn client_of(cx: &Caller) -> Client {
    Client::from_stamp(cx.label_id, cx.uid, cx.session, cx.sender)
}

/// One request being served: the broker's tables, and the subscription it
/// created, rolled back when the reply carrying its id cannot be delivered
/// (the caller timed out or is gone): nobody would know the id.
struct Request<'a> {
    broker: &'a mut Broker,
    created: Option<(u64, Client)>,
    /// The request's transaction, copied into the kernel's denial records.
    txn: Option<u64>,
}

impl Request<'_> {
    /// The index of subscription `id`, which only its creator may touch.
    fn owned(&self, id: u64, client: Client) -> Result<usize, Fault> {
        self.broker.index_of(id, client).map_err(refusal)
    }
}

/// Whether `cx` may publish `topic` under the platform's `system/` namespace
/// (anything else is the kernel ACL's business alone).
///
/// `system/` is the platform's own audited record (service status,
/// clipboard/launch audit records, denial markers): `logd` treats every event
/// under it as authentic. The kernel ACL stays in its bootstrap-allow state
/// until a policy is loaded, so without this check any task could forge audit
/// records here. The platform publishers (sysmond, clipboardd, mimed, init)
/// run as uid 0; a dedicated system uid gets its own subtree only
/// (`may_publish_system`), and the audio driver and mixer (`_snd`, `_audio`)
/// their stream events, `system/audio/...` alone (issue #453).
fn may_publish(cx: &Caller, topic: &str) -> bool {
    if !is_system_topic(topic) {
        return true;
    }
    if !may_publish_system(topic, cx.uid) && !sndpolicy::may_publish_audio_event(cx.uid, topic) {
        return false;
    }
    // A driver uid speaks for the card it serves, not for every card (root is
    // the console's boot identity).
    match nic_link_ifname(topic) {
        Some(ifname) => cx.uid == 0 || holds_nic_name(cx.sender, ifname),
        None => true,
    }
}

impl generated::Server for Request<'_> {
    fn publish(
        &mut self,
        cx: &Caller,
        topic: String,
        payload: Vec<u8>,
        retained: bool,
    ) -> Result<u64, Fault> {
        if payload.is_empty() || !valid_topic(&topic) {
            return Err(refuse(errno::EINVAL));
        }
        if payload.len() > topics_client::MAX_PAYLOAD {
            return Err(refuse(errno::E2BIG));
        }
        // Policy first: a denied publish stores nothing and is audited.
        let txn = self.txn.unwrap_or(0);
        topics_client::authorize(cx.sender, topics_client::MODE_PUBLISH, &topic, txn)
            .map_err(|_| refuse(errno::EACCES))?;
        if !may_publish(cx, &topic) {
            return Err(refuse(errno::EACCES));
        }
        // `ENOMEM` only for a retained value over its publisher's own budget:
        // queues shed their oldest events instead. A publish is never
        // retried, so a timeout means "maybe published" (idl/topics.midl).
        self.broker
            .publish(&topic, client_of(cx), payload, retained)
            .map_err(refusal)
    }

    fn subscribe(
        &mut self,
        cx: &Caller,
        filter: String,
        qos: u32,
        depth: u32,
        events: libmessenger::Buffer,
        notify: u64,
    ) -> Result<u64, Fault> {
        // The ring first: every refusal after this drops the sink, which
        // closes both handles the request carried.
        let sink = RingSink::attach(events, notify).map_err(refuse)?;
        let qos =
            topics_client::Qos::from_parts(qos, depth).ok_or_else(|| refuse(errno::EINVAL))?;
        let parsed = Filter::parse(&filter).ok_or_else(|| refuse(errno::EINVAL))?;
        let txn = self.txn.unwrap_or(0);
        topics_client::authorize(cx.sender, topics_client::MODE_SUBSCRIBE, &filter, txn)
            .map_err(|_| refuse(errno::EACCES))?;
        let client = client_of(cx);
        let id = self
            .broker
            .subscribe(client, parsed, qos, sink)
            .map_err(|(why, _sink)| refusal(why))?;
        self.created = Some((id, client));
        Ok(id)
    }

    fn unsubscribe(&mut self, cx: &Caller, subscription: u64) -> Result<(), Fault> {
        self.broker
            .remove(subscription, client_of(cx))
            .map_err(refusal)
    }

    /// A stranger's or a stale kick changes nothing; a oneway call has no
    /// one to tell.
    fn kick(&mut self, cx: &Caller, subscription: u64) {
        let _ = self.broker.kick(subscription, client_of(cx));
    }

    fn list_topics(&mut self, _: &Caller) -> Result<Vec<generated::TopicInfo>, Fault> {
        Ok(self.broker.list())
    }

    fn stats(&mut self, cx: &Caller, subscription: u64) -> Result<generated::Stats, Fault> {
        let sub = &self.broker.subscriptions[self.owned(subscription, client_of(cx))?];
        Ok(generated::Stats {
            qos: sub.qos.code(),
            depth: sub.qos.depth(),
            queued: sub.queued(),
            delivered: sub.delivered,
            matched: sub.matched,
            drops: sub.drops,
        })
    }

    fn ping(&mut self, _: &Caller) -> Result<(), Fault> {
        Ok(())
    }
}

/// Handle one topics parcel and end the turn: write what it queued into the
/// subscribers' rings, waking those that asked, *then* reply. So a publisher
/// that has its reply knows every subscriber's ring already holds the event
/// (a request it sends next cannot overtake it), and a subscriber's retained
/// replay is in its ring when its subscribe returns.
pub(super) fn serve_topic(
    endpoint: &messenger::Endpoint,
    broker: &mut Broker,
    message: &messenger::Message,
) {
    let mut request = Request {
        broker,
        created: None,
        txn: message.txn,
    };
    let parcel = generated::dispatch(&mut request, message);
    let created = request.created;
    broker.fill();
    let delivered = match message.txn {
        Some(txn) => reply::send(endpoint, txn, &parcel, "reply") == Reply::Delivered,
        // A one-way call has nobody to tell the id.
        None => false,
    };
    if let Some((id, client)) = created.filter(|_| !delivered) {
        broker.rollback(id, client);
    }
    // After the reply, so the caller does not wait for it.
    broker.probe();
}
