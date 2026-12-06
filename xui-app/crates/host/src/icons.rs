#![forbid(unsafe_code)]

//! The platform's icon theme, for the pictures a portable app crate shows in
//! its own lists: a row's file, a settings page (docs/icon-themes.md).
//!
//! The crate names a freedesktop icon (`folder`, `preferences-system-time`)
//! and asks [`themed`]. LazyOS answers from the desktop's Breeze theme:
//! `xui_app` installs its loader with [`set_provider`] when an app starts.
//! A host that installs none (a headless test) gets `None`, and the crate
//! draws its own single-colour outline. Toolbars and icon buttons keep their
//! outlines either way.

use std::cell::Cell;

use xui_core::icon::{IconRef, Lucide};

/// Turns an icon name and the sides wanted (design pixels) into a picture
/// at once; the picture itself may arrive later (an empty handle filled by a
/// worker), and the same name gives the same handle.
pub type Provider = fn(&str, &'static [u32]) -> IconRef;

/// A list row's icon side, in design pixels.
pub const ROW: &[u32] = &[16];

thread_local! {
    /// The UI thread's icon theme; icons are UI-thread handles.
    static PROVIDER: Cell<Option<Provider>> = const { Cell::new(None) };
}

/// Install the platform's icon theme for this (UI) thread.
pub fn set_provider(provider: Provider) {
    PROVIDER.with(|cell| cell.set(Some(provider)));
}

/// The themed icon `name` at a list row's size, or `None` when the platform
/// has no icon theme.
pub fn themed(name: &str) -> Option<IconRef> {
    themed_sizes(name, ROW)
}

/// The themed icon `name` for a menu entry or list row, or `outline` when the
/// platform has no icon theme.
pub fn or_outline(name: &str, outline: Lucide) -> IconRef {
    themed(name).unwrap_or(IconRef::Lucide(outline))
}

/// The themed icon `name` at each of `sides`, or `None` when the platform
/// has no icon theme.
pub fn themed_sizes(name: &str, sides: &'static [u32]) -> Option<IconRef> {
    PROVIDER
        .with(Cell::get)
        .map(|provider| provider(name, sides))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_provider_no_icon_then_the_providers_answer() {
        // Each test runs on its own thread: nothing is installed yet.
        assert_eq!(themed("folder"), None);
        fn outline(name: &str, sides: &'static [u32]) -> IconRef {
            assert_eq!((name, sides), ("folder", ROW));
            Lucide::Folder.into()
        }
        set_provider(outline);
        assert_eq!(themed("folder"), Some(IconRef::Lucide(Lucide::Folder)));
    }
}
