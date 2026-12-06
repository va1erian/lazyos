//! The section list: the sidebar's `IconView` model.

use xui_core::widget::IconModel;
use xui_core::IconRef;
use xui_core::Lucide;

/// One page of the Settings window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Appearance,
    Windows,
    Keyboard,
    Menu,
    Hidden,
    Time,
    About,
    Accounts,
    Defaults,
}

/// The sections view's tiles are `IconSize::Medium`: 32 design pixels.
const SECTION_ICON: &[u32] = &[32];

impl Section {
    /// Sidebar order. Session scripts (`xui_settings*.json`) click rows by
    /// position: a new section moves the rows below it, so re-record their
    /// clicks. Hidden apps sits next to Menu (issue #509 §5), which moved
    /// Time & Date and About down one row; Accounts (docs/accounts-plan.md
    /// U1) comes next, and Default apps last, so no row moved.
    pub const ALL: [Section; 9] = [
        Section::Appearance,
        Section::Windows,
        Section::Keyboard,
        Section::Menu,
        Section::Hidden,
        Section::Time,
        Section::About,
        Section::Accounts,
        Section::Defaults,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::Windows => "Windows",
            Section::Time => "Time & Date",
            Section::Keyboard => "Keyboard",
            Section::Menu => "Menu",
            Section::Hidden => "Hidden apps",
            Section::About => "About",
            Section::Accounts => "Accounts",
            Section::Defaults => "Default apps",
        }
    }

    /// The section's freedesktop icon name (docs/icon-themes.md).
    pub const fn icon_name(self) -> &'static str {
        match self {
            Section::Appearance => "preferences-desktop-theme",
            Section::Windows => "preferences-system-windows",
            Section::Time => "preferences-system-time",
            Section::Keyboard => "preferences-desktop-keyboard",
            Section::Menu => "application-menu",
            Section::Hidden => "view-hidden",
            Section::About => "help-about",
            Section::Accounts => "system-users",
            Section::Defaults => "preferences-desktop-default-applications",
        }
    }

    /// The outline a host without an icon theme shows instead.
    pub const fn outline(self) -> Lucide {
        match self {
            Section::Appearance => Lucide::Monitor,
            Section::Windows => Lucide::AppWindow,
            Section::Time => Lucide::History,
            Section::Keyboard => Lucide::TextCursorInput,
            Section::Menu => Lucide::List,
            Section::Hidden => Lucide::EyeOff,
            Section::About => Lucide::Info,
            Section::Accounts => Lucide::Users,
            Section::Defaults => Lucide::ExternalLink,
        }
    }

    /// The section's position in [`Section::ALL`].
    pub const fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(index: usize) -> Option<Section> {
        Section::ALL.get(index).copied()
    }
}

/// The `IconView` model over [`Section::ALL`].
pub struct SectionsModel;

impl IconModel for SectionsModel {
    fn items(&self) -> usize {
        Section::ALL.len()
    }

    fn icon(&self, item: usize) -> Option<IconRef> {
        let section = Section::from_index(item)?;
        Some(
            xui_host::icons::themed_sizes(section.icon_name(), SECTION_ICON)
                .unwrap_or(section.outline().into()),
        )
    }

    fn line(&self, item: usize, line: usize) -> Option<&str> {
        match line {
            0 => Section::from_index(item).map(Section::label),
            _ => None,
        }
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

    #[test]
    fn every_section_icon_ships() {
        for section in Section::ALL {
            assert!(shipped(section.icon_name()), "{section:?}");
        }
    }
    use super::*;

    #[test]
    fn model_lists_every_section_in_order() {
        let model = SectionsModel;
        assert_eq!(model.items(), Section::ALL.len());
        for (i, section) in Section::ALL.iter().enumerate() {
            assert_eq!(model.line(i, 0), Some(section.label()));
            assert!(model.icon(i).is_some());
            assert_eq!(model.line(i, 1), None);
        }
        assert_eq!(model.line(Section::ALL.len(), 0), None);
    }

    #[test]
    fn from_index_round_trips_and_rejects_out_of_range() {
        assert_eq!(Section::from_index(0), Some(Section::Appearance));
        assert_eq!(Section::from_index(99), None);
        for (i, section) in Section::ALL.iter().enumerate() {
            assert_eq!(section.index(), i);
            assert_eq!(Section::from_index(i), Some(*section));
        }
    }
}
