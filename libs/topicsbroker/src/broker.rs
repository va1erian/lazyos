//! The topics broker's tables: subscriptions, QoS queues, retained values,
//! fanout and the drop accounting behind `docs/messenger.md` section 7.2's
//! QoS table, under per-tenant budgets.
//!
//! # Tenants
//!
//! Limits are charged to a [`Tenant`], not to a task slot. A slot names one
//! thread and is reused after the task exits, so keying a budget on it lets an
//! app with many threads multiply its allowance and lets an unrelated task
//! inherit a dead one's charges. A tenant is the kernel-stamped
//! `(label, uid, session)` of an app (all its threads and processes share
//! one budget), or one platform task slot (no label, no login session, the
//! rule the kernel uses for the `WaitFor` reserve). Who may pull or
//! remove a subscription is a different question and stays with the creating
//! [`Client`] (slot and tenant).
//!
//! # The budgets
//!
//! * **Bytes.** Retained values are charged to the tenant that published them
//!   and queued events to the tenant that subscribed, so an app can exhaust
//!   only its own allowance ([`TENANT_BYTES`], [`SYSTEM_TENANT_BYTES`] for
//!   platform tasks). Behind the allowances sits the global [`MAX_BYTES`];
//!   the last [`SYSTEM_RESERVE`] of it is kept for platform tasks.
//! * **Subscriptions** ([`TENANT_SUBSCRIPTIONS`] per app) and **retained
//!   values** ([`TENANT_RETAINED`] per app): the last
//!   [`SYSTEM_SUBSCRIPTION_RESERVE`] subscription rows and
//!   [`SYSTEM_TOPIC_RESERVE`] topic rows are kept for platform tasks too.
//!
//! So apps together can never starve the services, and one app, however many
//! threads or processes it runs, never holds more than its tenant's share.
//! Apps of different labels, uids or sessions are different tenants and can
//! still fill the shared app part between them (a pool of tenants, not a
//! per-user guarantee). A queue that has no room sheds its own oldest events
//! instead of refusing the publisher; only a retained publish is refused
//! (`NoRoom`), and only the one that would exceed its own tenant's budget.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use messenger_generated::os_lazy_messenger_topics_v1::{Event, TopicInfo};

use crate::filter::{is_system_topic, Filter};
use crate::ledger::Account;
use crate::limits::{
    MAX_SUBSCRIPTIONS, MAX_TOPICS, SYSTEM_SUBSCRIPTION_RESERVE, SYSTEM_TENANT_SUBSCRIPTIONS,
    SYSTEM_TOPIC_RESERVE, TENANT_SUBSCRIPTIONS,
};
use crate::qos::Qos;
use crate::queue::{Filled, Subscription};
use crate::retained::Retained;
use crate::sink::Sink;
use crate::tenant::{Client, Tenant};

/// Why the broker refused a request; `messengerd` maps each to an errno-style
/// code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// A table or budget is full (`ENOMEM`).
    NoRoom,
    /// The caller holds too many of something (`EAGAIN`).
    Busy,
    /// No such subscription (`ENOENT`).
    NotFound,
    /// The subscription is someone else's (`EPERM`).
    NotOwner,
    /// The request itself is malformed (`EINVAL`).
    Invalid,
}

/// A topic the broker has seen at least one publish for.
struct TopicRow {
    topic: String,
    retained: bool,
}

/// The tables. `S` is the ring and notification each subscription writes
/// to and wakes ([`Sink`]).
pub struct Broker<S> {
    pub subscriptions: Vec<Subscription<S>>,
    /// Retained value per topic, most recent last, with the tenant it is
    /// charged to.
    pub(crate) retained: Vec<Retained>,
    topics: Vec<TopicRow>,
    next_subscription: u64,
    next_sequence: u64,
    /// Per-tenant ledger of what [`Broker::used`] is made of.
    pub(crate) accounts: BTreeMap<Tenant, Account>,
    /// Bytes held across every account.
    pub(crate) used: usize,
    /// Subscriptions with queued events to move into their rings at the end
    /// of the turn ([`Broker::fill`]), so a turn touches only what changed.
    pub(crate) dirty: Vec<u64>,
    /// Where [`Broker::probe`] looks next.
    probe: usize,
}

impl<S> Default for Broker<S> {
    /// An empty broker; ids start at 1 so 0 is never a valid handle.
    fn default() -> Self {
        Broker {
            subscriptions: Vec::new(),
            retained: Vec::new(),
            topics: Vec::new(),
            next_subscription: 1,
            next_sequence: 1,
            accounts: BTreeMap::new(),
            used: 0,
            dirty: Vec::new(),
            probe: 0,
        }
    }
}

impl<S: Sink> Broker<S> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Live `(topics, subscriptions)` counts under the platform's `system/`
    /// root, for the soak evidence markers. Counting the whole table would
    /// let the `messengerctl` self-test's own `topics/`, `selftest/` traffic
    /// satisfy the soak's threshold without `sysmond`, `clipboardd` or
    /// `mimed` ever publishing centrally.
    pub fn counts(&self) -> (usize, usize) {
        let topics = self
            .topics
            .iter()
            .filter(|row| is_system_topic(&row.topic))
            .count();
        let subs = self
            .subscriptions
            .iter()
            .filter(|sub| sub.filter.segments.first().is_some_and(|s| s == "system"))
            .count();
        (topics, subs)
    }

    /// Bytes held for retained values and queued events.
    pub fn bytes_used(&self) -> usize {
        self.used
    }

    /// Bytes charged to `tenant` (retained values it published plus the
    /// queues it subscribed).
    pub fn bytes_of(&self, tenant: &Tenant) -> usize {
        self.accounts.get(tenant).map_or(0, |account| account.bytes)
    }

    /// How many retained values `tenant` holds.
    pub fn retained_by(&self, tenant: &Tenant) -> usize {
        self.accounts
            .get(tenant)
            .map_or(0, |account| account.retained)
    }

    /// How many subscriptions `tenant` holds.
    pub fn owned_by(&self, tenant: &Tenant) -> usize {
        self.subscriptions
            .iter()
            .filter(|sub| sub.tenant == *tenant)
            .count()
    }

    /// Create a subscription for `client` writing to `sink`, and queue any
    /// retained value its filter matches (`docs/messenger.md` 7.2: "new
    /// subscribers get it immediately"; the turn's [`Broker::fill`] writes
    /// it). Returns its id, or the sink back with the refusal. Refused when
    /// the table is full (an app's part stops short of
    /// [`SYSTEM_SUBSCRIPTION_RESERVE`]) or its tenant already holds its share
    /// ([`TENANT_SUBSCRIPTIONS`]), after reaping the subscriptions whose
    /// subscriber is gone; the byte budget never refuses a subscribe (queues
    /// shed instead).
    pub fn subscribe(
        &mut self,
        client: Client,
        filter: Filter,
        qos: Qos,
        sink: S,
    ) -> Result<u64, (Refusal, S)> {
        if let Err(why) = self.room_for(client) {
            return Err((why, sink));
        }
        let id = self.next_subscription;
        self.next_subscription += 1;
        self.subscriptions
            .push(Subscription::new(id, client, filter, qos, sink));
        let index = self.subscriptions.len() - 1;
        let replay: Vec<Event> = self
            .retained
            .iter()
            .filter(|held| self.subscriptions[index].filter.matches(&held.event.topic))
            .map(|held| held.event.clone())
            .collect();
        for mut event in replay {
            event.retained = true;
            self.deliver(index, event);
        }
        Ok(id)
    }

    /// Whether `client` may make one more subscription, reaping dead ones
    /// (a subscriber that died on a quiet topic was never signalled, so
    /// nothing else would find it) before saying no.
    fn room_for(&mut self, client: Client) -> Result<(), Refusal> {
        let platform = client.tenant.is_platform();
        let (rows, share) = if platform {
            (MAX_SUBSCRIPTIONS, SYSTEM_TENANT_SUBSCRIPTIONS)
        } else {
            (
                MAX_SUBSCRIPTIONS - SYSTEM_SUBSCRIPTION_RESERVE,
                TENANT_SUBSCRIPTIONS,
            )
        };
        if self.subscriptions.len() >= rows {
            self.reap_dead(None);
            if self.subscriptions.len() >= rows {
                return Err(Refusal::NoRoom);
            }
        }
        // One tenant cannot take the table.
        if self.owned_by(&client.tenant) >= share {
            self.reap_dead(Some(client.tenant));
            if self.owned_by(&client.tenant) >= share {
                return Err(Refusal::Busy);
            }
        }
        Ok(())
    }

    /// Remove every subscription (of `tenant`, or of anyone) whose
    /// subscriber no longer holds its notification.
    fn reap_dead(&mut self, tenant: Option<Tenant>) {
        let mut index = 0;
        while index < self.subscriptions.len() {
            let sub = &mut self.subscriptions[index];
            if tenant.is_none_or(|tenant| sub.tenant == tenant) && !sub.sink.alive() {
                self.remove_at(index);
            } else {
                index += 1;
            }
        }
    }

    /// Undo [`Broker::subscribe`] when its reply never reached `client` (the
    /// caller timed out or is gone, or the request was one way): nobody
    /// holds the id, so the entry would leak.
    pub fn rollback(&mut self, id: u64, client: Client) {
        let _ = self.remove(id, client);
    }

    /// Fan one publish out to every matching subscription, applying each
    /// subscription's QoS policy and counting drops. Returns the match count,
    /// which the publish reply reports. A retained publish that does not fit
    /// its tenant's budget is refused before anything changes.
    pub fn publish(
        &mut self,
        topic: &str,
        publisher: Client,
        payload: Vec<u8>,
        retained: bool,
    ) -> Result<u64, Refusal> {
        let mut event = Event {
            topic: String::from(topic),
            publisher: publisher.slot,
            sequence: 0,
            retained,
            payload,
        };
        if retained {
            self.check_retained(&event, publisher.tenant)?;
        }
        event.sequence = self.next_sequence;
        self.next_sequence += 1;
        if retained {
            self.store_retained(&event, publisher.tenant);
        }
        let mut matched = 0;
        for index in 0..self.subscriptions.len() {
            if self.subscriptions[index].filter.matches(topic) {
                matched += 1;
                let sub = &mut self.subscriptions[index];
                sub.matched += 1;
                self.deliver(index, event.clone());
            }
        }
        self.touch_topic(topic, retained, publisher.tenant.is_platform());
        Ok(matched)
    }

    /// Where `client`'s subscription `id` is, or why it is not theirs: the
    /// slot and the tenant must both be the creator's, so a task that reuses
    /// an exited one's slot as another tenant cannot touch its subscriptions.
    pub fn index_of(&self, id: u64, client: Client) -> Result<usize, Refusal> {
        let index = self
            .subscriptions
            .iter()
            .position(|sub| sub.id == id)
            .ok_or(Refusal::NotFound)?;
        if self.subscriptions[index].client() != client {
            return Err(Refusal::NotOwner);
        }
        Ok(index)
    }

    /// Drop a subscription, scoped to its owner. Its sink is dropped with
    /// it, which closes the ring and the notification.
    pub fn remove(&mut self, id: u64, client: Client) -> Result<(), Refusal> {
        let index = self.index_of(id, client)?;
        self.remove_at(index);
        Ok(())
    }

    /// Remove the subscription at `index` and return its bytes.
    pub(crate) fn remove_at(&mut self, index: usize) {
        let sub = self.subscriptions.remove(index);
        self.rebook(sub.tenant, sub.bytes, 0);
    }

    /// `Kick`: the subscriber drained a stalled ring; write what the queue
    /// holds at the end of the turn.
    pub fn kick(&mut self, id: u64, client: Client) -> Result<(), Refusal> {
        let index = self.index_of(id, client)?;
        self.mark_dirty(index);
        Ok(())
    }

    /// Put subscription `index` on the list [`Broker::fill`] works through.
    pub(crate) fn mark_dirty(&mut self, index: usize) {
        let sub = &mut self.subscriptions[index];
        if !sub.dirty {
            sub.dirty = true;
            self.dirty.push(sub.id);
        }
    }

    /// The end of a turn: move queued events into the rings of the
    /// subscriptions this turn touched and wake the subscribers that asked.
    /// A subscription whose subscriber is gone (its notification has no
    /// waiter) or whose ring is corrupt is removed, returning its tenant's
    /// budget at once.
    pub fn fill(&mut self) {
        for id in core::mem::take(&mut self.dirty) {
            let Some(index) = self.subscriptions.iter().position(|sub| sub.id == id) else {
                continue;
            };
            self.subscriptions[index].dirty = false;
            if self.change(index, |sub| sub.fill()) == Filled::Dead {
                self.remove_at(index);
            }
        }
    }

    /// Look at one subscription, the next in turn, and remove it when its
    /// subscriber is gone. A subscriber that crashed on a quiet topic is
    /// never signalled, so without this its ring (a buffer and two handles
    /// here) would wait for a full table or share to be noticed. One cheap
    /// check per call: call it after a turn's reply, off the caller's path.
    pub fn probe(&mut self) {
        if self.subscriptions.is_empty() {
            return;
        }
        let index = self.probe % self.subscriptions.len();
        self.probe = index + 1;
        if !self.subscriptions[index].sink.alive() {
            self.remove_at(index);
        }
    }

    /// Track a topic for [`Broker::list`]; an app's new topic may not take
    /// the rows kept for platform tasks.
    fn touch_topic(&mut self, topic: &str, retained: bool, platform: bool) {
        let rows = if platform {
            MAX_TOPICS
        } else {
            MAX_TOPICS - SYSTEM_TOPIC_RESERVE
        };
        if let Some(row) = self.topics.iter_mut().find(|row| row.topic == topic) {
            row.retained = row.retained || retained;
        } else if self.topics.len() < rows {
            self.topics.push(TopicRow {
                topic: String::from(topic),
                retained,
            });
        }
    }

    /// Snapshot the topic table with live subscriber counts.
    pub fn list(&self) -> Vec<TopicInfo> {
        self.topics
            .iter()
            .map(|row| TopicInfo {
                topic: row.topic.clone(),
                subscribers: self
                    .subscriptions
                    .iter()
                    .filter(|sub| sub.filter.matches(&row.topic))
                    .count() as u64,
                retained: row.retained,
            })
            .collect()
    }
}
