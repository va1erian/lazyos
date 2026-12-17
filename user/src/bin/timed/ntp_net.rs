//! What the network time client needs from the network stack: whether an
//! address exists, told by `netd`'s retained `system/net/<if>/addr` topic
//! (the doorbell that wakes the service) and confirmed with the stack's own
//! `Addresses` answer, and the two clients an exchange sends through.
//!
//! Everything is opened lazily and dropped on the first failure, like
//! `state.rs`'s links: `timed` starts before `netd` (and on an image with no
//! `netd` there is none), so a missing peer is retried quietly, not an error.

use alloc::rc::Rc;

use messenger_generated::os_lazy_net_stack_v1 as netstack_wire;
use user::central::{Bus, Subscription};
use user::messenger::client::Native;
use user::messenger::waitset::WaitSet;
use user::messenger::{netsock, netstack};
use user::sys;

/// Every interface's address, retained, so a late start sees the present
/// state and a lost lease arrives as an all-zero address.
fn addr_filter() -> Option<alloc::string::String> {
    netstack_wire::filter_system_net_addr("+").ok()
}

/// Ticks (100 Hz) between attempts to subscribe while that keeps failing.
const RETRY_TICKS: u64 = 3000;

pub(super) struct NetWatch {
    subscription: Option<Subscription>,
    stack: Option<netstack::Client>,
    /// One socket-service client for the life of the service: the client owns
    /// a 20 KiB reply buffer and the heap never gives it back.
    sockets: Option<Rc<netsock::Client>>,
    next_subscribe_try: u64,
}

impl NetWatch {
    pub(super) fn new() -> NetWatch {
        NetWatch {
            subscription: None,
            stack: None,
            sockets: None,
            next_subscribe_try: 0,
        }
    }

    /// Keep the service's wait set watching the address topic under
    /// `token`; whether it is watched.
    pub(super) fn watch(&mut self, set: &mut WaitSet, token: u64) -> bool {
        self.subscription
            .as_mut()
            .is_some_and(|sub| sub.watched() || sub.watch(set, token).is_ok())
    }

    /// Subscribe if not subscribed. Quiet when the broker is not up yet.
    pub(super) fn ensure(&mut self) {
        if self.subscription.is_some() || sys::clock() < self.next_subscribe_try {
            return;
        }
        self.next_subscribe_try = sys::clock() + RETRY_TICKS;
        let Ok(mut bus) = Bus::connect() else {
            return;
        };
        let Some(filter) = addr_filter() else {
            return;
        };
        let Ok(subscription) = bus.subscribe(&filter) else {
            return;
        };
        self.subscription = Some(subscription);
        self.next_subscribe_try = 0;
    }

    /// The tick to read again for a refused kick ([`Subscription::retry_at`]).
    pub(super) fn retry_at(&self) -> Option<u64> {
        self.subscription.as_ref()?.retry_at()
    }

    /// Give the subscription up (the client was switched off): it leaves
    /// the service's wait set as it goes.
    pub(super) fn release(&mut self) {
        if let Some(subscription) = self.subscription.take() {
            let _ = subscription.unsubscribe();
        }
    }

    /// Read the topic's ring when the wait reported it (`woke`); returns
    /// whether anything came. Reading it out arms the ring for the next wake.
    pub(super) fn drain(&mut self, woke: bool) -> bool {
        let Some(subscription) = &mut self.subscription else {
            return false;
        };
        if woke {
            subscription.ready();
        } else if subscription.retry_at().is_none() {
            return false;
        }
        let mut any = false;
        loop {
            match subscription.try_next() {
                Ok(Some(_)) => any = true,
                Ok(None) => break,
                Err(_) => {
                    // The broker went away: subscribe again on the next pass.
                    self.subscription = None;
                    return true;
                }
            }
        }
        any
    }

    /// Both clients, opened on first use. `None` while `netd` is not
    /// registered.
    pub(super) fn clients(&mut self) -> Option<(&netstack::Client, &Rc<netsock::Client>)> {
        if self.stack.is_none() {
            self.stack = netstack::Client::try_connect(Native).ok();
        }
        if self.sockets.is_none() {
            self.sockets = netsock::Client::connect().ok().map(Rc::new);
        }
        Some((self.stack.as_ref()?, self.sockets.as_ref()?))
    }

    /// Whether the stack holds an address right now; `None` when it cannot
    /// be asked (no `netd`, or it stopped answering: the clients are dropped
    /// so the next try resolves it again).
    pub(super) fn has_address(&mut self) -> Option<bool> {
        let (stack, _) = self.clients()?;
        match stack.addresses() {
            Ok(list) => Some(
                list.iter()
                    .any(|a| a.addr.len() == 4 && a.addr.iter().any(|&b| b != 0)),
            ),
            Err(_) => {
                self.stack = None;
                self.sockets = None;
                None
            }
        }
    }
}
