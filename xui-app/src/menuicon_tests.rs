use icontheme::FsSource;

use super::*;

/// A lookup over the Breeze themes the image ships, as rendered in the tree.
/// Relative to the crate, where tests run: a test binary built on Windows and
/// run under WSL cannot use the build host's absolute path.
fn shipped() -> Lookup<FsSource> {
    Lookup::new(FsSource, vec![String::from("../assets/icons")])
}

#[test]
fn a_menu_icon_resolves_at_the_ui_scale() {
    let mut lookup = shipped();
    let (path, image) = resolve(&mut lookup, "breeze", "document-save", 1).expect("16 px");
    assert!(
        path.ends_with("breeze/actions/16/document-save.png"),
        "{path}"
    );
    assert_eq!(image.size(), (16, 16));
    let (path, image) = resolve(&mut lookup, "breeze", "edit-copy", 2).expect("32 px");
    assert!(
        path.ends_with("breeze/actions/16@2x/edit-copy.png"),
        "{path}"
    );
    assert_eq!(image.size(), (32, 32));
}

#[test]
fn a_dark_desktop_gets_the_dark_pictures() {
    let mut lookup = shipped();
    let (path, light) = resolve(&mut lookup, "breeze", "edit-cut", 1).expect("light");
    assert!(path.contains("/breeze/"), "{path}");
    let (path, dark) = resolve(&mut lookup, "breeze-dark", "edit-cut", 1).expect("dark");
    assert!(path.contains("/breeze-dark/"), "{path}");
    assert_ne!(light.pixels(), dark.pixels(), "recoloured for a dark menu");
}

#[test]
fn a_longer_name_falls_back_to_its_shorter_form() {
    let mut lookup = shipped();
    let (path, _) = resolve(&mut lookup, "breeze", "edit-find-replace", 1).expect("edit-find");
    assert!(path.ends_with("/edit-find.png"), "{path}");
}

#[test]
fn unknown_and_hostile_names_have_no_picture() {
    let mut lookup = shipped();
    assert!(resolve(&mut lookup, "breeze", "no-such-icon-anywhere", 1).is_err());
    assert!(resolve(&mut lookup, "breeze", "../../etc/passwd", 1).is_err());
    assert!(resolve(&mut lookup, "../breeze", "document-save", 1).is_err());
}

#[test]
fn the_same_name_is_the_same_handle() {
    let first = bitmap("document-open");
    assert_eq!(bitmap("document-open"), first);
    assert_ne!(bitmap("document-new"), first);
    assert_eq!(themed("document-open"), IconRef::Bitmap(first));
}
