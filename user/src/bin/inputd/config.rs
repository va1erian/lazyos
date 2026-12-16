//! The keyboard layout, from `confd`.
//!
//! `sys/input/layout` selects it live; absent means the image's build-time
//! default (`LAZYOS_KBD_LAYOUT`, `us` unless set). Like `timed`, the `confd`
//! link is opened lazily and dropped on the first failure: `inputd` starts
//! beside `confd` and must keep typing working while it is not reachable.
//! The change subscription's notification sits in the loop's wait set, so a
//! new layout applies the moment it is stored.

use inputmap::{Layout, LAYOUT_KEY};
use libmessenger::client::{CallError, Errno};
use user::central::Subscription;
use user::messenger::confd::{
    connect, name_system_confd_changed, watch, Client as Confd, StoreError, ValueClient,
};
use user::messenger::waitset::WaitSet;
use user::sys;

/// Ticks (100 Hz) between attempts to reach `confd`.
const RETRY_TICKS: u64 = 100;

/// The layout an image boots with when `confd` holds none.
pub(super) fn default_layout() -> Layout {
    match option_env!("LAZYOS_KBD_LAYOUT") {
        Some(name) => Layout::from_name(name).unwrap_or(Layout::Us),
        None => Layout::Us,
    }
}

pub(super) struct Config {
    confd: Option<Confd>,
    watch: Option<Subscription>,
    synced: bool,
    next_try: u64,
    /// The loop's park woke for the subscription's notification.
    woken: bool,
}

impl Config {
    pub(super) fn new() -> Config {
        Config {
            confd: None,
            watch: None,
            synced: false,
            next_try: 0,
            woken: false,
        }
    }

    /// Keep the change subscription in the loop's wait set under `token`.
    pub(super) fn watch(&mut self, set: &mut WaitSet, token: u64) {
        if let Some(watch) = self.watch.as_mut().filter(|w| !w.watched()) {
            let _ = watch.watch(set, token);
        }
    }

    /// The subscription's notification woke the loop.
    pub(super) fn woke(&mut self) {
        self.woken = true;
    }

    /// The tick to try `confd` again while not synced (or to send a kick the
    /// broker refused again).
    pub(super) fn due(&self) -> Option<u64> {
        if !self.synced {
            return Some(self.next_try.max(1));
        }
        self.watch.as_ref().and_then(Subscription::retry_at)
    }

    /// The layout to use if it may have changed since the last call: `Some`
    /// after a (re)read of `confd`, `None` when nothing changed.
    pub(super) fn poll(&mut self) -> Option<Layout> {
        if !self.synced {
            if sys::clock() < self.next_try {
                return None;
            }
            return self.sync();
        }
        let mut changed = false;
        let mut lost = false;
        let woke = core::mem::take(&mut self.woken);
        if let Some(watch) = &mut self.watch {
            if woke {
                watch.ready();
            }
            loop {
                match watch.try_next() {
                    Ok(Some(_)) => changed = true,
                    Ok(None) => break,
                    Err(_) => {
                        lost = true;
                        break;
                    }
                }
            }
        }
        if lost {
            self.drop_link();
            return None;
        }
        if !changed {
            return None;
        }
        match self.read() {
            Ok(layout) => Some(layout),
            Err(_) => {
                self.drop_link();
                None
            }
        }
    }

    /// Read the layout and subscribe to changes.
    fn sync(&mut self) -> Option<Layout> {
        let layout = match self.read() {
            Ok(layout) => layout,
            Err(_) => {
                self.drop_link();
                return None;
            }
        };
        let topic = name_system_confd_changed(LAYOUT_KEY).ok();
        self.watch = match (&self.confd, topic) {
            (Some(_), Some(topic)) => watch(&topic).ok(),
            _ => None,
        };
        if self.watch.is_some() {
            self.synced = true;
        } else {
            // Without a subscription changes would go unnoticed: retry the
            // whole sync shortly.
            self.next_try = sys::clock() + RETRY_TICKS;
        }
        Some(layout)
    }

    /// The layout `confd` holds; absent or unknown falls back to the default
    /// rather than trusting arbitrary text.
    fn read(&mut self) -> Result<Layout, CallError<StoreError>> {
        if self.confd.is_none() {
            self.confd = Some(connect()?);
        }
        let client = self
            .confd
            .as_ref()
            .ok_or(CallError::Transport(Errno::NOENT))?;
        Ok(match client.get_value(LAYOUT_KEY)? {
            Some(confd::Value::Str(name)) => {
                Layout::from_name(&name).unwrap_or_else(default_layout)
            }
            Some(_) | None => default_layout(),
        })
    }

    fn drop_link(&mut self) {
        if let Some(watch) = self.watch.take() {
            let _ = watch.unsubscribe();
        }
        self.confd = None;
        self.synced = false;
        self.next_try = sys::clock() + RETRY_TICKS;
    }
}
