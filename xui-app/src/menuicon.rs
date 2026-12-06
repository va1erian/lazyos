//! Themed icons inside an app: its own File and Edit menus, its toolbars
//! (docs/icon-themes.md).
//!
//! `menuicon::themed("document-save")` hands back an [`IconRef`] at once, for
//! a menu or toolbar builder. The picture comes later: a worker thread looks
//! the name up in the icon theme that matches the desktop (`breeze`, or
//! `breeze-dark` on a dark desktop; the user's `~/.local/share/icons` first)
//! at the menu icon size and the UI scale, decodes the PNG (`winicon::load`:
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

/// What the worker needs: where to look and whom to tell.
struct Spec {
    theme: &'static str,
    scale: u32,
    channel: Channel,
    wake: Option<Waker>,
}

/// The names asked for so far and the worker's queue.
struct Loader {
    icons: HashMap<String, BitmapIcon>,
    jobs: Sender<(String, BitmapIcon)>,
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

/// The handle [`themed`] wraps: the same one for the same name.
pub fn bitmap(name: &str) -> BitmapIcon {
    LOADER.with(|cell| {
        let mut cell = cell.borrow_mut();
        let loader = cell.get_or_insert_with(start);
        if let Some(icon) = loader.icons.get(name) {
            return *icon;
        }
        let icon = BitmapIcon::empty();
        loader.icons.insert(name.to_owned(), icon);
        // A worker that could not start leaves the icon empty.
        let _ = loader.jobs.send((name.to_owned(), icon));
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
fn work(spec: Spec, queue: Receiver<(String, BitmapIcon)>) {
    let home = std::env::var("HOME").ok();
    let mut lookup = Lookup::system(home.as_deref());
    while let Ok(first) = queue.recv() {
        let mut filled = false;
        for (name, icon) in std::iter::once(first).chain(queue.try_iter()) {
            filled |= fill(&spec, &mut lookup, &name, icon);
        }
        if let (true, Some(wake)) = (filled, &spec.wake) {
            wake();
        }
    }
}

/// Resolve and decode one icon into `icon`; whether it got a picture.
fn fill<S: Source>(spec: &Spec, lookup: &mut Lookup<S>, name: &str, icon: BitmapIcon) -> bool {
    match resolve(lookup, spec.theme, name, spec.scale) {
        Ok((path, image)) => {
            let side = image.width();
            icon.set_images([image]);
            trace::line!(
                spec.channel,
                "MENUICON name={name} theme={} side={side} source={path}",
                spec.theme
            );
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
pub(crate) fn resolve<S: Source>(
    lookup: &mut Lookup<S>,
    theme: &str,
    name: &str,
    scale: u32,
) -> Result<(String, Image), String> {
    let path = lookup
        .find(theme, name, MENU_ICON, scale)
        .ok_or_else(|| format!("theme={theme} missing"))?;
    let image = crate::winicon::load(Path::new(&path)).ok_or_else(|| format!("bad={path}"))?;
    Ok((path, image))
}

#[cfg(test)]
#[path = "menuicon_tests.rs"]
mod tests;
