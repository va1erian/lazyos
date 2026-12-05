//! The start menu: which rows it shows and where they sit.
//!
//! The rows come from `init`'s `ListApps` (issue #509). Apps the user hides
//! (`ListApps.hidden`, the caller's `user/<uid>/menu/hidden/<sn>` over the
//! machine's `sys/menu/hidden/<sn>`) are left out of both row groups before
//! [`Menu::build`] sees them ([`visible`], [`installed_entries`]); they still
//! launch and open files.
//!
//! Rows run top-down: one row per menu category that has a desktop app
//! (installed ones and the built-in desktop programs, everything `ListApps`
//! gives a category), each opening a [`submenu`] of that category's apps
//! ([`groups`]); then the apps the user pinned (`sys/ui/menu`, none by
//! default: every app is in its category), then the three session rows
//! ([`power`]: "Log out...", "Restart...", "Shut down..."). A submenu lists every app of its category, pinned or not, at
//! most [`groups::MAX_PER_CATEGORY`]. The category section scrolls with the
//! wheel ([`Menu::scroll_by`]) when it is taller than the room above the
//! pinned rows.
//!
//! The panel's bottom sits on the taskbar, so rows are placed from the
//! bottom (the screenshot sessions click them by coordinate): the session
//! rows' centres are `H - 96` ("Log out..."), `H - 72` ("Restart...") and
//! `H - 48` ("Shut down..."), and with nothing pinned the last category row
//! is at `H - 120`, the one above it at `H - 144`, and so on, at `x = 134`.
//! On a 720-pixel desktop without networking that is Utilities at `y = 600`,
//! System at 576, Office at 552, Graphics at 528, Development at 504 and
//! Accessories at 480. Prefer clicking rows by name (`{"click_at": {"menu":
//! "System"}}`, issue #538). A submenu too
//! tall for its row slides up onto the taskbar, so its last rows are fixed
//! too: in System, Terminal is at `(338, 672)`, System Monitor at 648 and
//! Settings at 624. A pinned entry the image does not ship stays in the
//! list, greyed and disabled, so pinned row `j` of `m` is centred at
//! `y = H - 48 - (m + 2 - j) * 24` however the image was built. Hiding a
//! pinned app removes its row, which moves the rows above it down by one.
//!
//! The panel is [`WIDTH`] wide, sits at `x = 0` with its bottom edge on the
//! taskbar's top edge, and has a [`BANNER_W`]-wide vertical banner on its
//! left. Geometry here is panel-local.

use deskmenu::Entry;

use crate::taskbar::BAR_H;

pub mod groups;
pub mod icons;
mod power;
pub mod submenu;

use crate::Rect;
pub use groups::{Category, InstalledApp, MAX_PER_CATEGORY};
pub use power::{Action, Choice, Power, CONFIRM_QUIET_TICKS, POWER_ROWS};
pub use submenu::{Submenu, SUB_WIDTH};

/// Panel width.
pub const WIDTH: i32 = 240;
/// The vertical "LazyOS" banner on the left.
pub const BANNER_W: i32 = 28;
/// Row height.
pub const ROW_H: i32 = 24;
/// Padding above the first and below the last row.
pub const PAD: i32 = 4;

/// One start-menu row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The `init` registry app it launches.
    pub app: String,
    pub label: String,
    /// Whether the image ships the app; a disabled row is drawn greyed and
    /// does nothing when clicked.
    pub enabled: bool,
    /// What choosing it does ([`Action::Launch`] for an app row; `app` is
    /// empty for the power rows).
    pub action: Action,
}

/// The rows, installed apps first, power rows last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Menu {
    /// The rows on screen: `section[scroll..scroll + window]`, the
    /// configured rows, the power rows.
    rows: Vec<Row>,
    /// The whole category section, one row per category.
    section: Vec<Row>,
    /// The categories the section's rows open.
    categories: Vec<Category>,
    /// The first section row on screen.
    scroll: usize,
    /// How many section rows are on screen.
    window: usize,
    /// Until this tick a confirmation just swapped in ignores presses
    /// ([`CONFIRM_QUIET_TICKS`]); 0 when none is quiet.
    quiet_until: u64,
}

/// Where the installed section's visible part sits in it, for a scroll bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scroll {
    /// The first visible section row.
    pub first: usize,
    /// Visible section rows (the top `shown` rows of the panel).
    pub shown: usize,
    /// All section rows.
    pub total: usize,
}

/// The app list `init` reported, for deciding which rows are enabled.
#[derive(Clone, Copy)]
pub enum Shipped<'a> {
    /// `init` answered: exactly these ids are launchable.
    Known(&'a [String]),
    /// `init` could not be asked: treat every row as enabled (a launch of an
    /// unshipped app is refused by `init` anyway).
    Unknown,
}

impl Shipped<'_> {
    fn has(&self, app: &str) -> bool {
        match self {
            // A saved short id (`editor`) is shipped when its core app is.
            Shipped::Known(ids) => ids.iter().any(|id| deskmenu::same_app(id, app)),
            Shipped::Unknown => true,
        }
    }
}

impl Menu {
    /// Build the menu for a screen `screen_h` tall: the `installed` apps
    /// grouped by category, one row each ([`groups::rows`]), then
    /// `configured`, then the power rows. When the rows do not fit above the
    /// taskbar, the installed section shrinks first (and scrolls), so the
    /// configured rows keep their positions; the power rows always stay.
    pub fn build(
        installed: &[InstalledApp],
        configured: &[Entry],
        shipped: Shipped<'_>,
        screen_h: i32,
    ) -> Menu {
        let fit = usize::try_from((screen_h - BAR_H - PAD * 2) / ROW_H)
            .unwrap_or(0)
            .saturating_sub(POWER_ROWS);
        let configured = &configured[..configured.len().min(fit)];
        let room = fit - configured.len();
        let categories = groups::categories(installed);
        let section = groups::rows(&categories);
        let window = section.len().min(room);
        let mut rows: Vec<Row> = section[..window].to_vec();
        rows.extend(configured.iter().map(|entry| Row {
            app: entry.app.clone(),
            label: entry.label.clone(),
            enabled: shipped.has(&entry.app),
            action: Action::Launch,
        }));
        rows.extend(power::ask_rows());
        Menu {
            rows,
            section,
            categories,
            scroll: 0,
            window,
            quiet_until: 0,
        }
    }

    /// Scroll the installed section by `lines` rows (negative: up), within
    /// its bounds. Returns whether anything moved.
    pub fn scroll_by(&mut self, lines: i64) -> bool {
        let last = i64::try_from(self.section.len() - self.window).unwrap_or(0);
        let now = i64::try_from(self.scroll).unwrap_or(0);
        let target = usize::try_from(now.saturating_add(lines).clamp(0, last)).unwrap_or(0);
        if target == self.scroll {
            return false;
        }
        self.scroll = target;
        let shown = &self.section[target..target + self.window];
        self.rows.splice(..self.window, shown.iter().cloned());
        true
    }

    /// The installed section's scroll position, when it does not all fit.
    pub fn scroll(&self) -> Option<Scroll> {
        (self.window < self.section.len()).then_some(Scroll {
            first: self.scroll,
            shown: self.window,
            total: self.section.len(),
        })
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The panel height for the current rows.
    pub fn height(&self) -> i32 {
        self.rows.len() as i32 * ROW_H + PAD * 2
    }

    /// The panel's screen origin on a screen `screen_h` tall: bottom edge on
    /// the taskbar's top edge.
    pub fn origin(&self, screen_h: i32) -> (i32, i32) {
        (0, (screen_h - BAR_H - self.height()).max(0))
    }

    /// Row `index`'s panel-local rectangle.
    pub fn row_rect(&self, index: usize) -> Option<Rect> {
        (index < self.rows.len()).then(|| {
            Rect::new(
                BANNER_W,
                PAD + index as i32 * ROW_H,
                WIDTH - BANNER_W,
                ROW_H,
            )
        })
    }

    /// The row under panel-local `(x, y)`, enabled or not.
    pub fn row_at(&self, x: i32, y: i32) -> Option<usize> {
        if !(BANNER_W..WIDTH).contains(&x) || y < PAD {
            return None;
        }
        let index = usize::try_from((y - PAD) / ROW_H).ok()?;
        (index < self.rows.len()).then_some(index)
    }

    /// The categories, in section order.
    pub fn categories(&self) -> &[Category] {
        &self.categories
    }

    /// The submenu row `index` opens (a category row), placed beside it on a
    /// screen `screen_h` tall.
    pub fn submenu(&self, index: usize, screen_h: i32) -> Option<Submenu> {
        let Action::Submenu(category) = self.rows.get(index)?.action else {
            return None;
        };
        let (_, oy) = self.origin(screen_h);
        let top = oy + self.row_rect(index)?.y;
        Some(Submenu::new(
            category,
            self.categories.get(category)?,
            top,
            screen_h,
        ))
    }

    /// The row opening category `id`'s submenu.
    pub fn find_category(&self, id: &str) -> Option<usize> {
        self.rows.iter().position(|row| match row.action {
            Action::Submenu(index) => self.categories.get(index).is_some_and(|c| c.id == id),
            _ => false,
        })
    }

    /// The row launching `app`.
    pub fn find(&self, app: &str) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| row.action == Action::Launch && row.app == app)
    }

    /// The row with `action`.
    pub fn find_action(&self, action: Action) -> Option<usize> {
        self.rows.iter().position(|row| row.action == action)
    }
}

/// `entries` without the apps `hidden` says the menu leaves out, order kept.
pub fn visible(mut entries: Vec<Entry>, hidden: impl Fn(&str) -> bool) -> Vec<Entry> {
    entries.retain(|entry| !hidden(&entry.app));
    entries
}

/// One `ListApps` row as the menu reads it.
#[derive(Clone, Copy, Debug)]
pub struct Listed<'a> {
    pub id: &'a str,
    pub name: &'a str,
    /// Installed by the package manager (`id` is a `system_name`).
    pub installed: bool,
    /// The menu group; empty for a console program, which the menu omits.
    pub category: &'a str,
    /// Left out of the caller's menu.
    pub hidden: bool,
}

/// Whether `app` (a configured id, possibly a pre-F5 short id) is one of the
/// `listed` apps `ListApps` marked hidden for the caller.
pub fn listed_hidden(listed: &[Listed<'_>], app: &str) -> bool {
    listed
        .iter()
        .any(|row| row.hidden && deskmenu::same_app(row.id, app))
}

/// The menu's app rows from `init`'s registry rows: the desktop apps (every
/// installed one, and the built-ins with a category such as the Terminal)
/// that are not hidden, labelled with their name (cleaned, falling back to
/// the id). Console programs (no category) stay out.
pub fn installed_entries<'a>(apps: impl IntoIterator<Item = Listed<'a>>) -> Vec<InstalledApp> {
    apps.into_iter()
        .filter(|row| (row.installed || !row.category.is_empty()) && !row.hidden)
        .filter_map(|row| {
            installed_entry(row.id, row.name).map(|entry| InstalledApp {
                entry,
                category: String::from(row.category),
            })
        })
        .collect()
}

/// One installed-app row. Its id is the package's reverse-DNS `system_name`
/// (`org.lazy.counter`), which may be longer than a configured entry's id
/// (`deskmenu::MAX_APP`), so it is checked against the system-name rule.
fn installed_entry(id: &str, name: &str) -> Option<Entry> {
    if !deskmenu::valid_system_name(id) {
        return None;
    }
    let label = deskmenu::clean_label(name);
    Some(Entry {
        app: String::from(id),
        label: if label.is_empty() {
            String::from(id)
        } else {
            label
        },
    })
}

#[cfg(test)]
mod power_tests;
#[cfg(test)]
mod tests;
