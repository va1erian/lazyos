//! The shell's colours: the `sys/ui/*` settings in `confd` resolved through
//! `libs/uitheme`, the same palette the compositor paints window chrome with,
//! so the taskbar, the menu and the wallpaper always match the windows.
//!
//! The feed also follows the taskbar clock format (`sys/time/clock24`,
//! `sys/time/show_seconds`, the Settings app's Time & Date page), which `xuid`
//! followed while it painted the taskbar, and the desktop picture
//! (`sys/ui/wallpaper`, [`super::wallpaper`]).
//!
//! The settings are re-read when `confd` announces a change (its
//! `system/confd/changed/#` topic and this user's `user/<uid>/confd/changed/#`),
//! not on a timer: a read is some twenty `Get`s on the thread that draws the
//! taskbar. Until both topics are followed they are re-read every
//! [`POLL_TICKS`], and every [`SAFETY_TICKS`] after that in case an
//! announcement was lost; a
//! missing `confd` keeps the defaults (or the last values read). A shell
//! running as a user other than the administrator reads that user's own
//! `user/<uid>/ui/*` keys over the machine ones (issue #407), the same overlay
//! `xuid` paints the window chrome with.

use lazyshell::clock::{self, ClockFormat};
use messenger_generated::os_lazy_confd_v1 as confd_wire;
use uitheme::{Mode, Palette, Settings};
use xui_core::{Canvas, Color, Rect, Theme};

use super::services;
use crate::fabric::{pull, Feed, Watch};
use crate::sys;

/// How often the settings are re-read (100 Hz ticks) while `confd`'s changes
/// are not followed: three seconds.
const POLL_TICKS: u64 = 300;
/// How often they are re-read anyway once the changes are followed: a minute.
const SAFETY_TICKS: u64 = 6000;
/// Two reads are at least this far apart (half a second), however fast the
/// announcements come: a slider dragged in Settings writes its key many
/// times a second.
const GAP_TICKS: u64 = 50;

/// Whether a change topic is about a key this feed reads (`sys/ui/*`,
/// `sys/time/*`, the user's `ui/*`); every other key is someone else's.
fn concerns(topic: &str) -> bool {
    topic.contains("/ui/") || topic.contains("/time/")
}

/// Follows `sys/ui/*` and the clock format.
pub struct ThemeFeed {
    settings: Settings,
    clock: ClockFormat,
    /// The desktop picture's path; empty for the plain background colour.
    wallpaper: String,
    /// The uid this shell runs as, read once (`None` until it is known).
    uid: Option<u32>,
    next_poll: u64,
    /// The machine's and this user's change topics, once followed.
    machine_changes: Option<Feed<confd_wire::Change>>,
    user_changes: Option<Feed<confd_wire::Change>>,
    /// When the settings are read next whatever the topics said.
    next_read: u64,
    /// A change was announced and not read yet, and the earliest tick to
    /// read it at ([`GAP_TICKS`]).
    dirty: bool,
    not_before: u64,
    /// Whether the topics were reported as followed.
    reported: bool,
}

impl ThemeFeed {
    /// The default (dark) settings; nothing read yet.
    pub fn new() -> ThemeFeed {
        ThemeFeed {
            settings: Settings::default(),
            clock: ClockFormat::default(),
            wallpaper: String::new(),
            uid: None,
            next_poll: 0,
            machine_changes: None,
            user_changes: None,
            next_read: 0,
            dirty: false,
            not_before: 0,
            reported: false,
        }
    }

    /// The palette for the current settings.
    pub fn palette(&self) -> Palette {
        uitheme::resolve(&self.settings)
    }

    /// The taskbar clock format in effect.
    pub fn clock_format(&self) -> ClockFormat {
        self.clock
    }

    /// The desktop picture's path; empty when none is set.
    pub fn wallpaper(&self) -> &str {
        &self.wallpaper
    }

    /// Whether the dark preset is selected.
    pub fn is_dark(&self) -> bool {
        self.settings.mode == Mode::Dark
    }

    /// Whether light text reads better on the plain desktop colour than dark
    /// text: the colour in use, not the mode, since a dark background can be
    /// chosen in the light mode (and the other way round).
    pub fn background_is_dark(&self) -> bool {
        uitheme::text_on(self.palette().background) == uitheme::LIGHT_TEXT
    }

    /// Follow the change topics not followed yet; `true` once both are.
    fn follow(&mut self) -> bool {
        if self.machine_changes.is_none() {
            self.machine_changes = confd_wire::subscribe_system_confd_changed(&mut Watch, "#").ok();
        }
        if self.user_changes.is_none() {
            self.user_changes = self.uid.and_then(|uid| {
                confd_wire::subscribe_user_confd_changed(&mut Watch, &uid.to_string(), "#").ok()
            });
        }
        // The administrator has no keys of its own over the machine's.
        let personal = self.uid.is_some_and(uitheme::personal);
        let followed = self.machine_changes.is_some() && (self.user_changes.is_some() || !personal);
        if followed && !self.reported {
            self.reported = true;
            crate::trace::line!(crate::trace::Channel::Shell, "THEME:FOLLOWED");
        }
        followed
    }

    /// Whether `confd` announced a change since the last look (the queues are
    /// in memory: the thread's hub fills them off the broker's doorbell).
    fn announced(&mut self) -> bool {
        let mut changed = false;
        for feed in [&mut self.machine_changes, &mut self.user_changes] {
            if let Some(stream) = feed.as_mut() {
                pull(stream, |event| changed |= concerns(&event.topic));
            }
        }
        changed
    }

    /// Re-read the settings when a change was announced (or when due, see
    /// the module text); `true` when they changed.
    pub fn poll(&mut self) -> bool {
        let now = sys::clock_ticks();
        self.dirty |= self.announced();
        let due = now >= self.next_read || (self.dirty && now >= self.not_before);
        if !due {
            // Still to follow the topics: try again at the polling cadence.
            if now >= self.next_poll {
                self.next_poll = now.saturating_add(POLL_TICKS);
                self.follow();
            }
            return false;
        }
        if self.uid.is_none() {
            self.uid = sys::cred_get(None).ok().map(|cred| cred.uid);
        }
        self.dirty = false;
        self.not_before = now.saturating_add(GAP_TICKS);
        // Followed before the read, so a change during it is announced.
        let followed = self.follow();
        // Until this read succeeds it is tried again soon (confd may be starting).
        self.next_read = now.saturating_add(POLL_TICKS);
        let mut next = Settings::default();
        for key in uitheme::ALL_KEYS {
            match self.theme_value(key) {
                Ok(value) => next.apply(key, value.as_ref()),
                // confd is not there (yet): keep what we have.
                Err(_) => return false,
            }
        }
        let format = match (
            services::confd_get(clock::CLOCK24_KEY),
            services::confd_get(clock::SHOW_SECONDS_KEY),
        ) {
            (Ok(hour24), Ok(seconds)) => clock::format_from(hour24.as_ref(), seconds.as_ref()),
            _ => self.clock,
        };
        let wallpaper = match self.theme_value(uitheme::KEY_WALLPAPER) {
            Ok(value) => uitheme::wallpaper_path(value.as_ref())
                .unwrap_or_default()
                .to_owned(),
            Err(_) => self.wallpaper.clone(),
        };
        if followed {
            self.next_read = now.saturating_add(SAFETY_TICKS);
        }
        let changed = next != self.settings || format != self.clock || wallpaper != self.wallpaper;
        self.settings = next;
        self.clock = format;
        self.wallpaper = wallpaper;
        changed
    }

    /// The value in effect for the machine theme key `key`: this user's own
    /// `user/<uid>/ui/...` key when it has one, else the machine's.
    fn theme_value(&self, key: &str) -> Result<Option<confd::Value>, i64> {
        let machine = services::confd_get(key)?;
        let own = match self.uid.and_then(|uid| uitheme::user_key(uid, key)) {
            Some(path) => services::confd_get(&path)?,
            None => None,
        };
        Ok(uitheme::overlay(machine, own))
    }
}

impl Default for ThemeFeed {
    fn default() -> ThemeFeed {
        ThemeFeed::new()
    }
}

/// A `0xRRGGBB` palette colour as an xui colour.
pub fn color(rgb: u32) -> Color {
    Color::hex(rgb & 0x00FF_FFFF)
}

/// The xui theme for the desktop surface: the preset's widget theme on the
/// wallpaper colour, so the icon view's background is the wallpaper. In dark
/// mode the wallpaper deepens toward the bottom (Midnight's window gradient).
/// `dark` is what the launcher labels sit on: the picture when one is shown,
/// else the background colour in use (either may be dark in the light mode).
pub fn desktop_theme(palette: &Palette, dark: bool) -> Theme {
    let mut theme = chrome_look(dark);
    theme.background = color(palette.background);
    theme.background_end = if dark {
        color(uitheme::mix(palette.background, 0, 1, 3))
    } else {
        theme.background
    };
    theme.accent = color(palette.overlay_selected);
    // The preset's ink was chosen for its own accent; match the one in use.
    theme.text_on_accent = color(uitheme::text_on(palette.overlay_selected));
    theme
}

/// The decoration the shell's own surfaces (taskbar, menu) paint with:
/// Midnight's gradients and bevels in dark mode, Daylight's in light mode.
pub fn chrome_look(dark: bool) -> Theme {
    if dark {
        Theme::midnight()
    } else {
        xui_settings::theme_ops::daylight()
    }
}

/// Fills `rect` with a bar background around `rgb`: a vertical gradient from a
/// little lighter to darker when `look` is decorated, flat otherwise. A light
/// look darkens less: the bar holds dark text, which a navy-style fade to
/// mid-grey would starve of contrast.
pub fn fill_bar(canvas: &mut dyn Canvas, rect: Rect, rgb: u32, look: &Theme) {
    let mut bar = *look;
    bar.background = color(rgb);
    bar.background_end = color(rgb);
    if xui_core::theme::look::decorated(look) {
        bar.background = color(uitheme::mix(rgb, 0xFF_FF_FF, 1, 12));
        let fade = if look.is_dark { 4 } else { 12 };
        bar.background_end = color(uitheme::mix(rgb, 0, 1, fade));
    }
    xui_core::theme::look::paint_background(canvas, rect, rect, &bar);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_follow_the_background_colour_not_the_mode() {
        let mut feed = ThemeFeed::new();
        assert!(feed.background_is_dark());
        feed.settings.mode = Mode::Light;
        assert!(!feed.background_is_dark());
        // A dark swatch chosen in the light mode needs light labels.
        feed.settings.bg = Some(0x3A_42_56);
        assert!(feed.background_is_dark());
    }

    #[test]
    fn the_desktop_theme_paints_on_the_wallpaper() {
        let palette = uitheme::resolve(&Settings::default());
        let theme = desktop_theme(&palette, true);
        assert_eq!(theme.background, color(palette.background));
        assert!(theme.is_dark);
        assert_eq!(
            theme.text_on_accent,
            color(uitheme::text_on(palette.overlay_selected))
        );
        assert_eq!(color(0x12_34_56), Color::rgb(0x12, 0x34, 0x56));
    }
}
