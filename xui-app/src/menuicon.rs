//! Themed icons inside an app: its own File and Edit menus, its toolbars, and
//! the pictures of its lists and icon views (docs/icon-themes.md).
//!
//! `menuicon::themed("document-save")` hands back an [`IconRef`] at once, for
//! a menu or toolbar builder. The picture comes later: a worker thread looks
//! the name up in the icon theme that matches the desktop (`breeze`, or
//! `breeze-dark` on a dark desktop; the user's `~/.local/share/icons` first)
//! at the menu icon size and the UI scale, decodes the PNG (`winicon::load_picture`:
//! size-capped, header checked), fills the [`BitmapIcon`] and rings the
//! event loop's doorbell, which repaints the windows
//! (`LazyOSBackend::repaint_for_icons`). So the UI thread reads no file and
//! decodes nothing, and painting the icon again costs a registry lookup.
//!
//! Each name is resolved once per UI thread. A name the theme lacks (after
//! the specification's shortening at dashes) leaves its handle empty, which
//! draws nothing, and says so in a `MENUICON none` line. The theme, scale and
//! doorbell are fixed at the first call: an app started with
//! `xui_app::app(..).run` has them from the start; a program that asks before
//! (or without) it gets the light theme at scale 1 and no prompt repaint.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::{Rc, Weak};
use std::sync::mpsc::{self, Receiver, Sender};

use icontheme::{Lookup, Source};
use xui_core::backend::{Backend, Waker, WindowId};
use xui_core::icon::{BitmapIcon, IconRef};
use xui_core::image::Image;

use crate::backend::LazyOSBackend;
use crate::shell::themed::theme_name;
use crate::trace::{self, Channel};

/// A menu icon's side, in design pixels (xui's menu icon column).
pub const MENU_ICON: u32 = 16;

/// The sides of an icon view's tiles, in design pixels (xui's small, medium
/// and large `IconSize`s), for [`themed_sizes`]. 64 too: a theme without a
/// 48 directory answers 48 with its 32 picture, and a large tile then takes
/// the 64 one rather than drawing the 32 up.
pub const TILE_ICONS: &[u32] = &[16, 32, 48, 64];

/// What the worker needs: where to look and whom to tell.
struct Spec {
    theme: &'static str,
    scale: u32,
    channel: Channel,
    wake: Option<Waker>,
}

/// One icon to resolve: its name, its sides in design pixels, the handle.
type Job = (String, &'static [u32], BitmapIcon);

/// The names asked for so far, by the sides asked for (a handful of sets),
/// and the worker's queue. Keyed sides first so a lookup, made for each
/// visible row on every paint, borrows the name instead of copying it.
struct Loader {
    icons: HashMap<&'static [u32], HashMap<String, BitmapIcon>>,
    jobs: Sender<Job>,
}

thread_local! {
    /// The app's backend and channel, set when the app starts.
    static HOST: RefCell<Option<(Weak<LazyOSBackend>, Channel)>> = const { RefCell::new(None) };
    /// Started by the first themed icon asked for.
    static LOADER: RefCell<Option<Loader>> = const { RefCell::new(None) };
}

/// Tell themed icons which app they draw for (`xui_app::app(..).run`).
pub(crate) fn attach(backend: &Rc<LazyOSBackend>, channel: Channel) {
    HOST.with(|host| *host.borrow_mut() = Some((Rc::downgrade(backend), channel)));
}

/// The freedesktop icon `name` (`document-save`, `edit-copy`, ...) from the
/// desktop's icon theme, for a menu entry or toolbar button.
pub fn themed(name: &str) -> IconRef {
    IconRef::Bitmap(bitmap(name))
}

/// The freedesktop icon `name` at each of `sides` (design pixels), for a
/// picture drawn at more than one size: a file's tile in an icon view, whose
/// size the user picks ([`TILE_ICONS`]). xui draws the smallest picture at
/// least as large as the tile.
pub fn themed_sizes(name: &str, sides: &'static [u32]) -> IconRef {
    IconRef::Bitmap(bitmap_sizes(name, sides))
}

/// The handle [`themed`] wraps: the same one for the same name.
pub fn bitmap(name: &str) -> BitmapIcon {
    bitmap_sizes(name, &[MENU_ICON])
}

/// The handle [`themed_sizes`] wraps: the same one for the same name and sides.
pub fn bitmap_sizes(name: &str, sides: &'static [u32]) -> BitmapIcon {
    LOADER.with(|cell| {
        let mut cell = cell.borrow_mut();
        let loader = cell.get_or_insert_with(start);
        let known = loader.icons.entry(sides).or_default();
        if let Some(icon) = known.get(name) {
            return *icon;
        }
        let icon = BitmapIcon::empty();
        known.insert(name.to_owned(), icon);
        // A worker that could not start leaves the icon empty.
        let _ = loader.jobs.send((name.to_owned(), sides, icon));
        icon
    })
}

/// Start the worker with the desktop's theme and scale.
fn start() -> Loader {
    let spec = spec();
    let (jobs, queue) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name(String::from("menuicon"))
        .spawn(move || work(spec, queue));
    if let Err(error) = spawned {
        trace::line!(Channel::Ui, "MENUICON none worker={error}");
    }
    Loader {
        icons: HashMap::new(),
        jobs,
    }
}

/// The attached app's theme, scale, channel and doorbell; a light theme at
/// scale 1 when no app is attached.
fn spec() -> Spec {
    let host = HOST.with(|host| host.borrow().clone());
    let Some((backend, channel)) =
        host.and_then(|(weak, channel)| Some((weak.upgrade()?, channel)))
    else {
        return Spec {
            theme: theme_name(false),
            scale: 1,
            channel: Channel::Ui,
            wake: None,
        };
    };
    Spec {
        theme: theme_name(backend.desktop_is_dark()),
        scale: backend.scale().max(1),
        channel,
        wake: Some(backend.waker(WindowId::from_raw(0))),
    }
}

/// The worker: resolve, decode and fill each asked-for icon in turn, and
/// ring the doorbell once per batch (every ring repaints every window).
fn work(spec: Spec, queue: Receiver<Job>) {
    let home = std::env::var("HOME").ok();
    let mut lookup = Lookup::system(home.as_deref());
    while let Ok(first) = queue.recv() {
        let mut filled = false;
        for (name, sides, icon) in std::iter::once(first).chain(queue.try_iter()) {
            filled |= fill(&spec, &mut lookup, &name, sides, icon);
        }
        if let (true, Some(wake)) = (filled, &spec.wake) {
            wake();
        }
    }
}

/// Resolve and decode one icon at each of `sides` into `icon`; whether it
/// got a picture.
fn fill<S: Source>(
    spec: &Spec,
    lookup: &mut Lookup<S>,
    name: &str,
    sides: &[u32],
    icon: BitmapIcon,
) -> bool {
    match resolve_sizes(lookup, spec.theme, name, sides, spec.scale) {
        Ok(found) => {
            let mut images = Vec::with_capacity(found.len());
            for (path, image) in found {
                let side = image.width();
                trace::line!(
                    spec.channel,
                    "MENUICON name={name} theme={} side={side} source={path}",
                    spec.theme
                );
                images.push(image);
            }
            icon.set_images(images);
            true
        }
        Err(why) => {
            trace::line!(spec.channel, "MENUICON none name={name} {why}");
            false
        }
    }
}

/// Find `name` in `theme` at the menu icon size and `scale`, and decode it.
/// `Err` says why there is no picture.
#[cfg(test)]
pub(crate) fn resolve<S: Source>(
    lookup: &mut Lookup<S>,
    theme: &str,
    name: &str,
    scale: u32,
) -> Result<(String, Image), String> {
    let mut found = resolve_sizes(lookup, theme, name, &[MENU_ICON], scale)?;
    Ok(found.remove(0))
}

/// Find `name` in `theme` at each of `sides` and `scale`, and decode each
/// distinct file once (a theme without a size answers with its nearest). A
/// size whose file is missing or refused is skipped; `Err` says why there is
/// no picture at all.
pub(crate) fn resolve_sizes<S: Source>(
    lookup: &mut Lookup<S>,
    theme: &str,
    name: &str,
    sides: &[u32],
    scale: u32,
) -> Result<Vec<(String, Image)>, String> {
    let mut found: Vec<(String, Image)> = Vec::new();
    let mut why = format!("theme={theme} missing");
    for &side in sides {
        let Some(path) = lookup.find(theme, name, side, scale) else {
            continue;
        };
        if found.iter().any(|(known, _)| *known == path) {
            continue;
        }
        match crate::winicon::load_picture(Path::new(&path)) {
            Some(image) => found.push((path, image)),
            None => why = format!("bad={path}"),
        }
    }
    if found.is_empty() {
        return Err(why);
    }
    Ok(found)
}

#[cfg(test)]
#[path = "menuicon_tests.rs"]
mod tests;
