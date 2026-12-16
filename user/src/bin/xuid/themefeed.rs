//! Live theme: follows the `sys/ui/*` settings in `confd` (issue: Settings app),
//! overlaid with the desktop user's own `user/<uid>/ui/*` (issue #407).
//! The clock format (`sys/time/*`) belongs to the LazyShell taskbar (#157).
//!
//! On the first successful poll the feed reads every key, then subscribes to
//! `system/confd/changed/sys/ui/#`; any change event triggers a re-read
//! (the topic carries only the path, never the value). The subscriptions'
//! notifications sit in the compositor's wait set (`sources.rs`), so a
//! change is applied the moment it is published. The resolved palette is
//! installed into [`theme`](super::theme) and the caller repaints when it
//! changed. Everything is bounded and retried: `xuid` must never stall or
//! fail because `confd` or the broker is late, in which case the compiled-in
//! defaults simply stay in effect.
//!
//! The user is whoever runs the shell ([`ThemeFeed::follow_user`], from the
//! shell's `Subscribe`): a graphical login's LazyShell runs as that user.
//! For every account (any uid but 0), each of its `user/<uid>/ui/*`
//! keys shadows the machine key, and the feed also follows
//! `user/<uid>/confd/changed/ui/#`, which only that uid and root (`xuid`) may
//! subscribe to.
//!
//! Re-reads allocate (the user bump allocator never reclaims), but they happen
//! only when a setting actually changes.

use alloc::string::String;
use libmessenger::client::Deadline;
use messenger_generated::topics;
use uitheme::Settings;
use user::central::{Bus, Subscription};
use user::messenger::confd::{connect, wire, Client, ValueClient};
use user::messenger::topics_client::Qos;
use user::messenger::waitset::WaitSet;
use user::sys;
use user::trace;

use super::theme;

/// Ticks between attempts to reach `confd` or the broker while unreachable.
const RETRY_TICKS: u64 = 300;
/// Ticks the subscribe call may wait for the broker before it is abandoned.
const SUBSCRIBE_TICKS: u64 = 5;
/// Topic filter for every `sys/ui/*` change.
fn system_filter() -> Option<String> {
    wire::filter_system_confd_changed("sys/ui/#").ok()
}

pub(super) struct ThemeFeed {
    /// Held for the life of the compositor: closing a resolved handle would
    /// take the service down with it.
    client: Option<Client>,
    watch: Option<Subscription>,
    /// The shell's uid when it has a personal theme ([`uitheme::personal`]).
    user: Option<u32>,
    /// The change subscription for `user`'s own theme keys.
    user_watch: Option<Subscription>,
    /// The compositor's park woke for a change subscription.
    woken: bool,
    next_connect: u64,
    /// The settings currently applied, for change detection.
    settings: Settings,
    /// The cursor size read from confd and the size the compositor last took.
    cursor_size: u32,
    cursor_taken: u32,
    /// The cursor theme text in effect and the one the compositor last took.
    cursor_theme: Option<String>,
    cursor_theme_taken: Option<String>,
    /// Minutes of quiet before the screen blanks (`sys/ui/screen/off_minutes`,
    /// `0`: never); `idle.rs` follows it.
    screen_off: u32,
}

impl ThemeFeed {
    /// Install the default palette and start with nothing connected.
    pub(super) fn new() -> ThemeFeed {
        let settings = Settings::default();
        theme::set_palette(&uitheme::resolve(&settings));
        ThemeFeed {
            client: None,
            watch: None,
            user: None,
            user_watch: None,
            woken: false,
            next_connect: 0,
            settings,
            cursor_size: uitheme::DEFAULT_CURSOR_SIZE,
            cursor_taken: uitheme::DEFAULT_CURSOR_SIZE,
            cursor_theme: None,
            cursor_theme_taken: None,
            screen_off: uitheme::DEFAULT_SCREEN_OFF_MINUTES,
        }
    }

    /// Minutes of quiet before the screen blanks; `0` is never.
    pub(super) fn screen_off_minutes(&self) -> u32 {
        self.screen_off
    }

    /// Decide the UI scale for this compositor's lifetime (docs/hidpi-plan.md):
    /// `sys/ui/scale` when `confd` already answers with one, else the image's
    /// default (`display.scale=` in `/boot/lazyos.cfg`, `LAZYOS_DISPLAY_SCALE`;
    /// `1` on a 2560x1440 screen is the roomy hi-res desktop), else `auto`,
    /// resolved against a `width x height` screen. One attempt only: the scale
    /// must be fixed before the first client asks for it, and a late `confd`
    /// simply leaves the default. The client stays held for the feed.
    pub(super) fn decide_scale(&mut self, width: u32, height: u32) -> u32 {
        if self.client.is_none() {
            self.client = connect().ok();
        }
        let stored = match &self.client {
            Some(client) => match client.get_value(uitheme::KEY_SCALE) {
                Ok(Some(value)) => Some(uitheme::UiScale::from_value(Some(&value))),
                _ => None,
            },
            None => None,
        };
        let setting = stored.or_else(boot_default_scale).unwrap_or_default();
        let scale = setting.resolve(width, height);
        theme::set_scale(scale);
        sys::write_str(&alloc::format!(
            "XUID:SCALE:{scale} setting={} screen={width}x{height}\n",
            setting.as_str()
        ));
        scale
    }

    /// The `confd` link, once reached (shared with `layoutfeed.rs`).
    pub(super) fn confd(&self) -> Option<&Client> {
        self.client.as_ref()
    }

    /// The new cursor size when `sys/ui/cursor/size` changed since the last
    /// call. The size has no palette effect, so it is reported on its own.
    pub(super) fn take_cursor_size(&mut self) -> Option<u32> {
        let changed = self.cursor_size != self.cursor_taken;
        self.cursor_taken = self.cursor_size;
        changed.then_some(self.cursor_size)
    }

    /// The cursor theme text (`None`: the built-in shapes) when
    /// `ui/cursor/theme` changed since the last call.
    pub(super) fn take_cursor_theme(&mut self) -> Option<Option<String>> {
        if self.cursor_theme == self.cursor_theme_taken {
            return None;
        }
        self.cursor_theme_taken = self.cursor_theme.clone();
        Some(self.cursor_theme.clone())
    }

    /// Whether the desktop animations are enabled (`sys/ui/anim`).
    pub(super) fn animations(&self) -> bool {
        self.settings.anim
    }

    /// Paint for the shell's user `uid` from now on; `true` when the palette
    /// changed and the screen needs a full repaint. The administrator (and
    /// the boot-time shell, uid 0) paints from the machine keys alone.
    pub(super) fn follow_user(&mut self, uid: u32) -> bool {
        let user = uitheme::personal(uid).then_some(uid);
        if user == self.user {
            return false;
        }
        self.user = user;
        if let Some(watch) = self.user_watch.take() {
            let _ = watch.unsubscribe();
        }
        sys::write_str(&alloc::format!("THEME:USER uid={uid}\n"));
        if let Some(uid) = user {
            self.user_watch = self.subscribe_user(uid);
        }
        self.reload()
    }

    /// Keep the change subscriptions in the compositor's wait set.
    pub(super) fn watch(&mut self, set: &mut WaitSet) {
        for (watch, token) in [
            (&mut self.watch, super::sources::THEME),
            (&mut self.user_watch, super::sources::USER_THEME),
        ] {
            if let Some(subscription) = watch.as_mut().filter(|s| !s.watched()) {
                let _ = subscription.watch(set, token);
            }
        }
    }

    /// A change subscription's notification woke the compositor.
    pub(super) fn woke(&mut self) {
        self.woken = true;
    }

    /// The tick to try reaching `confd` or the broker again, while not
    /// connected.
    pub(super) fn due(&self) -> Option<u64> {
        self.missing().then_some(self.next_connect.max(1))
    }

    fn missing(&self) -> bool {
        let user_missing = self.user.is_some() && self.user_watch.is_none();
        self.client.is_none() || self.watch.is_none() || user_missing
    }

    /// Follow confd; `true` when the palette changed and the screen needs a
    /// full repaint. Reading the rings is local memory, so it runs every pass;
    /// the notification word is taken only after a wake.
    pub(super) fn poll(&mut self) -> bool {
        let now = sys::clock();
        let woke = core::mem::take(&mut self.woken);
        // Drained first, whatever else is missing: a woken subscription left
        // unread keeps its notification ready and the compositor's park
        // would return at once until the next connect.
        let machine = drain(&mut self.watch, woke);
        let own = drain(&mut self.user_watch, woke);
        if self.missing() && now >= self.next_connect {
            self.next_connect = now + RETRY_TICKS;
            return self.connect();
        }
        if (machine || own) && self.client.is_some() {
            return self.reload();
        }
        false
    }

    /// Connect to confd and the broker, then read the current values.
    fn connect(&mut self) -> bool {
        if self.client.is_none() {
            // Expected to fail until `confd` registers; retried quietly.
            self.client = connect().ok();
        }
        if self.client.is_none() {
            return false;
        }
        if self.watch.is_none() {
            self.watch = system_filter().and_then(subscribe);
        }
        if let (Some(uid), None) = (self.user, &self.user_watch) {
            self.user_watch = self.subscribe_user(uid);
        }
        // Read even without a subscription so settings written before the
        // broker came up still apply; the next retry subscribes.
        self.reload()
    }

    /// Subscribe to `uid`'s own theme changes (`user/<uid>/confd/changed/ui/#`).
    fn subscribe_user(&self, uid: u32) -> Option<Subscription> {
        let uid = alloc::format!("{uid}");
        let filter = topics::build(
            wire::TOPIC_USER_CONFD_CHANGED,
            &[&uid, uitheme::USER_FILTER_PATH],
            topics::Mode::Subscribe,
        )
        .ok()?;
        subscribe(filter)
    }

    /// Re-read the theme keys and install the resulting palette; `true` when
    /// it changed what is on screen.
    fn reload(&mut self) -> bool {
        let Some(client) = &self.client else {
            return false;
        };
        let mut settings = Settings::default();
        for key in uitheme::ALL_KEYS {
            let Ok(machine) = client.get_value(key) else {
                // A failing service keeps the previous theme.
                return false;
            };
            let own = match self.user.and_then(|uid| uitheme::user_key(uid, key)) {
                Some(path) => match client.get_value(&path) {
                    Ok(value) => value,
                    Err(_) => return false,
                },
                None => None,
            };
            settings.apply(key, uitheme::overlay(machine, own).as_ref());
        }
        self.settings = settings;
        if let Ok(value) = client.get_value(uitheme::KEY_CURSOR_SIZE) {
            self.cursor_size = uitheme::cursor_size_from_value(value.as_ref());
        }
        // The user's own cursor theme shadows the machine's, like the keys.
        if let Ok(machine) = client.get_value(uitheme::KEY_CURSOR_THEME) {
            let own = self
                .user
                .and_then(|uid| uitheme::user_key(uid, uitheme::KEY_CURSOR_THEME))
                .and_then(|path| client.get_value(&path).ok().flatten());
            self.cursor_theme =
                uitheme::cursor_theme_from_value(uitheme::overlay(machine, own).as_ref());
        }
        // The user's own delay shadows the machine's, like the theme keys.
        if let Ok(machine) = client.get_value(uitheme::KEY_SCREEN_OFF) {
            let own = self
                .user
                .and_then(|uid| uitheme::user_key(uid, uitheme::KEY_SCREEN_OFF))
                .and_then(|path| client.get_value(&path).ok().flatten());
            self.screen_off =
                uitheme::screen_off_from_value(uitheme::overlay(machine, own).as_ref());
        }
        let changed = theme::set_palette(&uitheme::resolve(&settings));
        if changed {
            trace::line!(trace::Channel::Theme, "APPLIED");
        }
        changed
    }
}

/// Subscribe to `filter`, bounded: the compositor must not stall on a silent
/// broker. A failure is logged and retried by a later poll.
pub(super) fn subscribe(filter: String) -> Option<Subscription> {
    let within = Deadline::ticks(SUBSCRIBE_TICKS);
    let watch =
        Bus::connect().and_then(|mut bus| bus.subscribe_within(&filter, Qos::Latest, within));
    if let Err(error) = &watch {
        sys::write_str(&alloc::format!("THEME:WATCH:FAIL {filter} {error:?}\n"));
    }
    watch.ok()
}

/// Whether at least one change event arrived on `watch` (all pending ones
/// consumed). `woke`: the park reported its notification, whose word is
/// taken first. A broken subscription is dropped (and leaves the wait set),
/// so a later poll resubscribes.
pub(super) fn drain(watch: &mut Option<Subscription>, woke: bool) -> bool {
    let Some(subscription) = watch else {
        return false;
    };
    if woke {
        subscription.ready();
    }
    let mut any = false;
    loop {
        // A read of the event ring, never a wait: the compositor (and the
        // cursor) must not stall on the broker.
        match subscription.try_next() {
            Ok(Some(_)) => any = true,
            Ok(None) => break,
            Err(_) => {
                *watch = None;
                break;
            }
        }
    }
    any
}

/// The image's default scale: the `display.scale=` line of `lazyos.cfg`.
fn boot_default_scale() -> Option<uitheme::UiScale> {
    /// Longest config read (the kernel accepts 4096 bytes).
    const CFG_LIMIT: usize = 4096;
    let bytes = user::files::read_up_to(fhs::boot::LAZYOS_CFG_PATH, CFG_LIMIT).ok()?;
    uitheme::UiScale::from_cfg(core::str::from_utf8(&bytes).ok()?)
}
