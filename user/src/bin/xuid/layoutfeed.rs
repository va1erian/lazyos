//! The logged-in user's own keyboard layout (`user/<uid>/input/layout`,
//! `inputmap::session_layout`), for `inputd`.
//!
//! `inputd` may not read a user's `confd` keys and does not know who is
//! logged in; the compositor knows both (the shell's uid, like the theme in
//! `themefeed.rs`). This feed reads the key, follows its changes on
//! `user/<uid>/confd/changed/input/#`, and [`LayoutFeed::wanted`] is what
//! `inputlink.rs` hands `inputd` with `NoteSessionLayout`. `None` means the
//! machine default: no shell yet, uid 0, a user without a choice of its own,
//! a value no layout has, or a logout (the login screen types with the
//! machine's layout). Bounded and retried like the theme feed: a late `confd`
//! or broker only leaves the machine default in effect.

use alloc::format;
use user::trace;

use inputmap::session_layout::{user_layout_key, USER_FILTER_PATH};
use inputmap::Layout;
use messenger_generated::topics;
use user::central::Subscription;
use user::messenger::confd::{wire, Client, ValueClient};
use user::messenger::waitset::WaitSet;
use user::sys;

use super::themefeed::{drain, subscribe};

/// Ticks between attempts to read or subscribe while that failed.
const RETRY_TICKS: u64 = 300;

pub(super) struct LayoutFeed {
    /// The shell's uid, when it has a layout key of its own.
    user: Option<u32>,
    watch: Option<Subscription>,
    /// The user's key must be read again (a new user, a change, a failure).
    stale: bool,
    /// The user's own layout as last read.
    wanted: Option<Layout>,
    /// The compositor's park woke for the change subscription.
    woken: bool,
    next_retry: u64,
}

impl LayoutFeed {
    pub(super) fn new() -> LayoutFeed {
        LayoutFeed {
            user: None,
            watch: None,
            stale: false,
            wanted: None,
            woken: false,
            next_retry: 0,
        }
    }

    /// The layout `inputd` should use for this session (`None`: the
    /// machine default).
    pub(super) fn wanted(&self) -> Option<Layout> {
        self.wanted
    }

    /// The shell now runs as `uid`: follow that account's own layout.
    pub(super) fn follow_user(&mut self, uid: u32, confd: Option<&Client>) {
        let user = user_layout_key(uid).map(|_| uid);
        if user == self.user {
            return;
        }
        self.forget_user();
        self.user = user;
        self.stale = user.is_some();
        self.next_retry = 0;
        self.refresh(confd);
    }

    /// The session ended: back to the machine default.
    pub(super) fn forget_user(&mut self) {
        if let Some(watch) = self.watch.take() {
            let _ = watch.unsubscribe();
        }
        self.user = None;
        self.stale = false;
        self.wanted = None;
    }

    /// Keep the change subscription in the compositor's wait set.
    pub(super) fn watch(&mut self, set: &mut WaitSet) {
        if let Some(subscription) = self.watch.as_mut().filter(|s| !s.watched()) {
            let _ = subscription.watch(set, super::sources::LAYOUT);
        }
    }

    /// The change subscription's notification woke the compositor.
    pub(super) fn woke(&mut self) {
        self.woken = true;
    }

    /// The tick to read or subscribe again after a failure.
    pub(super) fn due(&self) -> Option<u64> {
        let pending = self.user.is_some() && (self.watch.is_none() || self.stale);
        pending.then_some(self.next_retry.max(1))
    }

    /// Follow the user's key: a read of the ring every pass (local memory),
    /// and of `confd` only when it changed.
    pub(super) fn poll(&mut self, confd: Option<&Client>) {
        let woke = core::mem::take(&mut self.woken);
        if self.user.is_none() {
            return;
        }
        if drain(&mut self.watch, woke) {
            self.stale = true;
        }
        self.refresh(confd);
    }

    /// Subscribe if not yet, then re-read the key if it may have changed.
    fn refresh(&mut self, confd: Option<&Client>) {
        let Some(uid) = self.user else { return };
        let now = sys::clock();
        if (self.watch.is_none() || self.stale) && now < self.next_retry {
            return;
        }
        if self.watch.is_none() {
            // Subscribed before the read, so a change in between is seen.
            self.watch = subscribe_user(uid);
            self.stale = true;
        }
        if self.stale {
            let read = confd
                .zip(user_layout_key(uid))
                .map(|(client, key)| client.get_value(&key));
            // A failing `confd` keeps the layout already in effect.
            if let Some(Ok(value)) = read {
                self.stale = false;
                self.set_wanted(uid, value);
            }
        }
        if self.watch.is_none() || self.stale {
            self.next_retry = now + RETRY_TICKS;
        }
    }

    fn set_wanted(&mut self, uid: u32, value: Option<confd::Value>) {
        let wanted = match value {
            Some(confd::Value::Str(name)) => Layout::from_name(&name),
            _ => None,
        };
        if wanted != self.wanted {
            self.wanted = wanted;
            let name = wanted.map_or("none", Layout::name);
            trace::line!(trace::Channel::Xuid, "LAYOUT:USER uid={uid} layout={name}");
        }
    }
}

/// Subscribe to `uid`'s own input settings changes.
fn subscribe_user(uid: u32) -> Option<Subscription> {
    let uid = format!("{uid}");
    let filter = topics::build(
        wire::TOPIC_USER_CONFD_CHANGED,
        &[&uid, USER_FILTER_PATH],
        topics::Mode::Subscribe,
    )
    .ok()?;
    subscribe(filter)
}
