//! Themed icons for the shell's own rows: the start menu, its submenus and
//! the taskbar (docs/icons.md, "Themed icons").
//!
//! A row names freedesktop icons (`lazyshell::menu::icons`); this resolves
//! them in the icon theme that matches the desktop (`breeze`, or
//! `breeze-dark` on a dark desktop) through `icontheme`, with the user's
//! `~/.local/share/icons` before the system's, and decodes the PNG once. An
//! app row prefers its package's own icon (`ListApps.icon`), at the package
//! size nearest the row. Every answer, including "none", is remembered, so
//! painting a row again reads no file.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use icontheme::{FsSource, Lookup};
use lazyshell::menu::icons::{app_names, row_icon, RowIcon};
use lazyshell::menu::{Category, Row};
use xui_core::image::Image;
use xui_core::{Canvas, Rect};

use super::icons::IconCache;
use crate::display::Client;

/// The theme of a light and of a dark desktop.
pub fn theme_name(dark: bool) -> &'static str {
    if dark {
        "breeze-dark"
    } else {
        "breeze"
    }
}

/// The side of a row icon, in design pixels.
pub const ROW_ICON: i32 = 16;
/// The gap between a row icon and its label, in design pixels.
pub const ROW_ICON_GAP: i32 = 6;

/// A lookup's question: `(names, size, scale, theme)`.
type Asked = (String, u32, u32, &'static str);

/// Resolved and decoded icons, keyed by what was asked.
pub struct Themed {
    lookup: RefCell<Lookup<FsSource>>,
    images: RefCell<IconCache>,
    /// What each question found (or that it found nothing).
    found: RefCell<HashMap<Asked, Option<String>>>,
    /// Each listed app's package icon path (`ListApps.icon`), by app id.
    apps: RefCell<Vec<(String, String)>>,
    /// Each window's `SetIcon` icon, by surface id (taskbar entries).
    windows: RefCell<HashMap<u64, Rc<Image>>>,
}

impl Themed {
    /// Icons for the user whose home is `$HOME` (when set).
    pub fn new() -> Themed {
        let home = std::env::var("HOME").ok();
        Themed {
            lookup: RefCell::new(Lookup::system(home.as_deref())),
            images: RefCell::new(IconCache::default()),
            found: RefCell::new(HashMap::new()),
            apps: RefCell::new(Vec::new()),
            windows: RefCell::new(HashMap::new()),
        }
    }

    /// Read window `surface`'s icon from the compositor (`GetIcon`), after
    /// it opened or changed its icon; `false` when nothing changed.
    pub fn fetch_window(&self, client: &Client, surface: u64) -> bool {
        let icon = client
            .get_icon(surface)
            .ok()
            .filter(|(side, _)| *side > 0)
            .and_then(|(side, rgba)| Image::from_rgba(side, side, rgba).ok());
        let mut windows = self.windows.borrow_mut();
        match icon {
            Some(icon) => {
                windows.insert(surface, Rc::new(icon));
                true
            }
            None => windows.remove(&surface).is_some(),
        }
    }

    /// Forget a closed window's icon.
    pub fn forget_window(&self, surface: u64) {
        self.windows.borrow_mut().remove(&surface);
    }

    /// Window `surface`'s icon, when it set one.
    pub fn window(&self, surface: u64) -> Option<Rc<Image>> {
        self.windows.borrow().get(&surface).cloned()
    }

    /// Remember each app's package icon (`(id, icon path)`), from `ListApps`.
    pub fn set_apps(&self, apps: Vec<(String, String)>) {
        *self.apps.borrow_mut() = apps;
    }

    /// The first of `names` the theme has, `size` design pixels at `scale`.
    pub fn named(&self, names: &[&str], size: u32, scale: u32, dark: bool) -> Option<Rc<Image>> {
        let theme = theme_name(dark);
        let key = (names.join(","), size, scale, theme);
        let path = self
            .found
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                self.lookup
                    .borrow_mut()
                    .find_first(theme, names, size, scale)
            })
            .clone()?;
        self.images.borrow_mut().get(&path)
    }

    /// App `id`'s icon: its package's, else a themed one.
    pub fn app(&self, id: &str, size: u32, scale: u32, dark: bool) -> Option<Rc<Image>> {
        let package = self
            .apps
            .borrow()
            .iter()
            .find(|(app, _)| deskmenu::same_app(app, id))
            .map(|(_, icon)| icon.clone())
            .filter(|icon| !icon.is_empty());
        package
            .and_then(|path| self.images.borrow_mut().get_sized(&path, size * scale))
            .or_else(|| self.named(app_names(id), size, scale, dark))
    }

    /// The icon of a menu `row`, at the row icon size.
    pub fn row(
        &self,
        row: &Row,
        categories: &[Category],
        scale: i32,
        dark: bool,
    ) -> Option<Rc<Image>> {
        let (size, scale) = (ROW_ICON as u32, scale.max(1) as u32);
        match row_icon(row, categories) {
            RowIcon::App(id) => self.app(id, size, scale, dark),
            RowIcon::Themed(names) => self.named(names, size, scale, dark),
            RowIcon::None => None,
        }
    }
}

/// Draw `icon` (when there is one) at the left of `area` (screen pixels),
/// vertically centred, `ROW_ICON` design pixels square at scale `s`.
pub fn draw_row_icon(canvas: &mut dyn Canvas, icon: Option<&Image>, area: Rect, left: i32, s: i32) {
    let Some(icon) = icon else { return };
    let side = ROW_ICON * s;
    let top = area.top + (area.height() - side) / 2;
    canvas.draw_image(icon, Rect::new(left, top, left + side, top + side));
}
