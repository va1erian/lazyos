//! Which icon each start-menu row shows (docs/icons.md, "Themed icons").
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

/// The themed icon of an app with no package icon (a built-in program).
pub fn app_names(id: &str) -> &'static [&'static str] {
    match id {
        "installer" => &["system-software-install", "application-x-executable"],
        "xui-shell" | "lazyshell" => &["user-desktop", "application-x-executable"],
        _ => &["application-x-executable"],
    }
}

#[cfg(test)]
mod tests {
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
    fn every_category_has_a_themed_icon() {
        for (id, _) in super::super::groups::CATEGORIES {
            assert_ne!(category_names(id), OTHER, "{id}");
        }
    }
}
