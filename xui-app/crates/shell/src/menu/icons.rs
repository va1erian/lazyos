//! Which icon each start-menu row shows (docs/icon-themes.md).
//!
//! An app row shows its package's own icon when it has one; every other row
//! names freedesktop icons, looked up in the user's icon theme (Breeze by
//! default) by the painter. Each list is tried in order, so a theme without
//! the first name still gets the next.

use super::{Action, Category, Power, Row};

/// What a row's icon is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowIcon<'a> {
    /// The package icon of the app with this id, else the themed names of
    /// [`app_names`].
    App(&'a str),
    /// The first of these themed icons the theme has.
    Themed(&'static [&'static str]),
    /// No icon (the confirmation's question).
    None,
}

/// The icon of `row`, where `categories` are the menu's (for a category
/// row's [`Action::Submenu`] index).
pub fn row_icon<'a>(row: &'a Row, categories: &[Category]) -> RowIcon<'a> {
    match row.action {
        Action::Launch => RowIcon::App(&row.app),
        Action::Submenu(index) => categories.get(index).map_or(RowIcon::Themed(OTHER), |c| {
            RowIcon::Themed(category_names(c.id))
        }),
        Action::Ask(power) | Action::Confirm(power) => RowIcon::Themed(power_names(power)),
        Action::Cancel => RowIcon::Themed(&["go-previous"]),
        Action::Question => RowIcon::None,
    }
}

/// The fallback for a category the theme lacks.
const OTHER: &[&str] = &["applications-other"];

/// The themed icon of a menu category (`lazypkg` spelling). Breeze has no
/// `applications-accessories`, so accessories falls back to utilities.
pub fn category_names(id: &str) -> &'static [&'static str] {
    match id {
        "accessories" => &["applications-accessories", "applications-utilities"],
        "development" => &["applications-development"],
        "games" => &["applications-games"],
        "graphics" => &["applications-graphics"],
        "internet" => &["applications-internet"],
        "office" => &["applications-office"],
        "system" => &["applications-system"],
        "utilities" => &["applications-utilities"],
        _ => OTHER,
    }
}

/// The themed icon of a session row.
pub fn power_names(power: Power) -> &'static [&'static str] {
    match power {
        Power::Logout => &["system-log-out"],
        Power::Reboot => &["system-reboot"],
        Power::PowerOff => &["system-shutdown"],
    }
}

/// The themed icon of an app with no package icon: a built-in program, or a
/// core app (by `system_name` or short id) while `init` has not said where
/// its package is. A core package's own icon is the same Breeze picture
/// (`xui-app/crates/app-icons`).
pub fn app_names(id: &str) -> &'static [&'static str] {
    match id.strip_prefix("os.lazy.").unwrap_or(id) {
        "installer" => &["system-software-install", "application-x-executable"],
        "xui-shell" | "lazyshell" => &["user-desktop", "application-x-executable"],
        "files" => &["system-file-manager", "folder"],
        "terminal" => &["utilities-terminal", "application-x-executable"],
        "editor" => &["accessories-text-editor", "text-x-generic"],
        "writer" => &["x-office-document", "text-x-generic"],
        "docs" => &["help-browser", "application-x-executable"],
        "settings" => &["preferences-system", "application-x-executable"],
        "sysmon" => &["utilities-system-monitor", "application-x-executable"],
        "archiver" => &["utilities-file-archiver", "application-x-archive"],
        _ => &["application-x-executable"],
    }
}

#[cfg(test)]
mod tests {

    /// Whether the Breeze tree the image ships has `name` (any context and
    /// size): a name it lacks would draw no icon.
    fn shipped(name: &str) -> bool {
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/icons/breeze");
        let dirs = |dir: &std::path::Path| {
            std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .collect::<Vec<_>>()
        };
        dirs(&root)
            .iter()
            .flat_map(|context| dirs(context))
            .any(|size| size.join(format!("{name}.png")).is_file())
    }

    /// Every name the start menu and the desktop ask for first.
    #[test]
    fn every_first_choice_ships() {
        let apps = [
            "installer",
            "lazyshell",
            "files",
            "terminal",
            "editor",
            "writer",
            "docs",
        ];
        let more = ["settings", "sysmon", "archiver", "unknown"];
        for id in apps.into_iter().chain(more) {
            assert!(shipped(app_names(id)[0]), "{id}");
        }
        for (id, _) in super::super::groups::CATEGORIES {
            let names = category_names(id);
            assert!(names.iter().any(|name| shipped(name)), "{id}");
        }
        for power in [Power::Logout, Power::Reboot, Power::PowerOff] {
            assert!(shipped(power_names(power)[0]), "{power:?}");
        }
        assert!(shipped("go-previous") && shipped("folder") && shipped("text-x-generic"));
    }
    use super::*;

    fn row(app: &str, action: Action) -> Row {
        Row {
            app: app.into(),
            label: String::new(),
            enabled: true,
            action,
        }
    }

    #[test]
    fn rows_name_their_icons() {
        let games = Category {
            id: "games",
            label: "Games",
            apps: Vec::new(),
        };
        let cats = [games];
        assert_eq!(
            row_icon(&row("doom", Action::Launch), &cats),
            RowIcon::App("doom")
        );
        assert_eq!(
            row_icon(&row("", Action::Submenu(0)), &cats),
            RowIcon::Themed(&["applications-games"])
        );
        assert_eq!(
            row_icon(&row("", Action::Submenu(9)), &cats),
            RowIcon::Themed(OTHER)
        );
        assert_eq!(
            row_icon(&row("", Action::Ask(Power::PowerOff)), &cats),
            RowIcon::Themed(&["system-shutdown"])
        );
        assert_eq!(row_icon(&row("", Action::Question), &cats), RowIcon::None);
    }

    #[test]
    fn core_apps_have_their_own_names() {
        assert_eq!(app_names("os.lazy.files")[0], "system-file-manager");
        assert_eq!(app_names("terminal")[0], "utilities-terminal");
        assert_eq!(app_names("os.lazy.unknown"), ["application-x-executable"]);
    }

    #[test]
    fn every_category_has_a_themed_icon() {
        for (id, _) in super::super::groups::CATEGORIES {
            assert_ne!(category_names(id), OTHER, "{id}");
        }
    }
}
