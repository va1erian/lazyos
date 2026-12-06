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
fn a_tile_icon_has_a_picture_per_size() {
    let mut lookup = shipped();
    let found = resolve_sizes(&mut lookup, "breeze", "folder", TILE_ICONS, 2).expect("folder");
    let sides: Vec<u32> = found.iter().map(|(_, image)| image.width()).collect();
    // 16 and 32 have their @2x pictures; 48 and 64 at scale 2 the nearest.
    assert_eq!(sides[..2], [32, 64], "{sides:?}");
    assert!(sides.len() >= 3 && sides[2] > 64, "{sides:?}");
    // A file type has no 48 directory: 64 is asked for too, so a large tile
    // at scale 1 is not a 32 picture drawn up.
    let found = resolve_sizes(&mut lookup, "breeze", "text-x-generic", TILE_ICONS, 1).unwrap();
    let sides: Vec<u32> = found.iter().map(|(_, image)| image.width()).collect();
    assert!(sides.iter().any(|&side| side >= 48), "{sides:?}");
    // A size that resolves to a file already found is not decoded again.
    let found = resolve_sizes(&mut lookup, "breeze", "folder", &[16, 16], 1).expect("folder");
    assert_eq!(found.len(), 1);
}
