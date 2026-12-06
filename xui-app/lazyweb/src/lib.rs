//! LazyWeb: the browser window, a client of `webd` (docs/lazyweb.md, docs/webd-plan.md P4).
//!
//! The window has a menu bar, a toolbar with a throbber, a status bar with a padlock
//! and the running downloads, Ctrl+L and the other keys, a browsing history and downloads folder
//! in the user's home, pages of its own (`about:history`, `about:downloads`, `about:lazyweb`,
//! the start page) and `mailto:` and other schemes handed to the app registered for them. The
//! page is WebKit's, in `webd`: one full view of webd's `browser` profile, driven through
//! `xui-webkit-remote`'s `RemoteEngine`, whose picture the page view (`xui-webkit`) shows and to
//! which it forwards the pointer and keys. This program links no WebKit.
//!
//! The parts with no window are tested on the host:
//!
//! - [`address`]: what the address bar turns typed text into (a host over HTTPS first, or a search).
//! - [`downgrade`]: the way back to HTTP when a host does not answer over HTTPS.
//! - [`suggest`]: the history suggestions under the address field.
//! - [`session`] and [`prefs`]: the last page kept for a crash, and the choices kept in `confd`.
//! - [`policy`]: which navigations the engine may make, which go to another app, which are
//!   the browser's own commands, and what a page may do without a user gesture.
//! - [`visits`]: the browsing history kept per user.
//! - [`places`]: the bookmarks, a checksummed record log (`bookmarks.log`).
//! - [`report`]: the issue report's Markdown (Help > Report an issue) and the trace it quotes.
//! - [`sanitize`]: outside text made fit to keep, show or report.
//! - [`downloads`]: naming and reserving downloads in the Downloads folder.
//! - [`pages`]: the built-in `about:` pages.
//! - [`notify`]: web notifications: per-site permission, the limits, the shell's toasts.
//! - [`blocker`]: the ad blocker's settings, its decision per navigation, its lists and their
//!   updates (issue #845).
//! - [`internal`]: those pages as the `data:` URLs the engine shows.
//!
//! The window itself ([`app`], [`chrome`]) is driven offscreen against a recording engine in
//! `tests/`. On LazyOS, `platform` runs it (the bin `xui-lazyweb`).

pub mod address;
pub mod app;
pub mod blocker;
pub mod bookmarks;
pub mod chrome;
pub mod context;
pub mod dialogs;
pub mod disk;
pub mod downgrade;
/// Naming and reserving downloads: its own crate (`lazydownloads`), shared with webd.
pub use lazydownloads as downloads;
pub mod frameclock;
pub mod handoff;
pub mod hang;
pub mod indicators;
pub mod internal;
pub mod keys;
pub mod memory;
pub mod notify;
pub mod pages;
pub mod places;
pub mod policy;
pub mod prefs;
pub mod report;
pub mod sanitize;
pub mod session;
pub mod strip;
pub mod suggest;
pub mod switch;
pub mod tabs;
pub mod transfers;
pub mod useragent;
pub mod visits;

#[cfg(all(target_os = "linux", target_env = "musl"))]
pub mod platform;

/// Whether the markers that name a page, an address or a file (the ones a person's privacy cares about)
/// may be printed: only in an image built with the UI probe (`LAZYOS_UI_PROBE=1`).
static NAMED_MARKERS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Allows or forbids the markers that name pages (the window sets it from the UI probe at start).
pub fn allow_named_markers(on: bool) {
    NAMED_MARKERS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Prints `LAZYWEB:<line>` when named markers are allowed.
pub fn named_marker(line: &str) {
    if NAMED_MARKERS.load(std::sync::atomic::Ordering::Relaxed) {
        marker(line);
    }
}

/// Prints `LAZYWEB:<line>`: a marker that names no page, address or file. The one place this
/// crate's evidence lines are printed from (the trace ratchet counts it once).
pub fn marker(line: &str) {
    // Kept for a report (Help > Report an issue) before it is printed.
    report::ring::record(line);
    // On LazyOS through the trace API (one write per line, the channel's mask); a host build, where
    // the tests run, has no console to write.
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    xui_app::trace::line!(xui_app::trace::Channel::LazyWeb, "{line}");
    #[cfg(not(all(target_os = "linux", target_env = "musl")))]
    println!("LAZYWEB:{line}");
}

/// The desktop's themed icon `name` (docs/icon-themes.md); a host build, where the tests run, has
/// no icon theme and shows `outline`.
pub(crate) fn themed_icon(name: &str, outline: xui_core::icon::Lucide) -> xui_core::icon::IconRef {
    #[cfg(all(target_os = "linux", target_env = "musl"))]
    {
        let _ = outline;
        xui_app::menuicon::themed(name)
    }
    #[cfg(not(all(target_os = "linux", target_env = "musl")))]
    {
        let _ = name;
        outline.into()
    }
}

/// `text` fit for one serial marker line: control characters (a title can
/// hold newlines) become spaces.
pub fn marker_text(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// The app's id: its data folder is `$HOME/.apps/<SYSTEM_NAME>`.
pub const SYSTEM_NAME: &str = "os.lazy.lazyweb";
/// The history file in that folder.
pub const HISTORY_FILE: &str = "history.tsv";
/// The downloads folder in the home.
pub const DOWNLOADS_DIR: &str = lazydownloads::FOLDER;
/// The bookmarks log, in the same folder (`places`).
pub const BOOKMARKS_FILE: &str = "bookmarks.log";
/// The sites allowed or blocked to notify, in the same folder (`origin<TAB>allow|block<TAB>time`).
pub const NOTIFY_FILE: &str = "notify.tsv";
