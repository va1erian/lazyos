//! Every packaged app's icon, from the Breeze icon theme.
//!
//! A package must carry `icons/app-16.png`, `-32` and `-128`
//! (`docs/packages.md`); the desktop shows the 32-pixel one. They are checked
//! in, and this crate is how they are made: each package names the
//! freedesktop icon its job has, taken from the Breeze theme the image ships
//! (`assets/icons/breeze`, rendered by `tools/icons/breeze`;
//! docs/icon-themes.md), so its launcher matches the menus and title bars.
//! An app with no icon name of its own takes its menu category's
//! (`applications-games`, ...). `cargo run -p app-icons` rewrites them all.

use std::path::Path;

use icontheme::{FsSource, Lookup};
use xui_canvas::Surface;
use xui_core::backend::Canvas;
use xui_core::image::Image;
use xui_core::Rect;

/// The side lengths every package ships, in pixels.
pub const SIZES: [u32; 3] = [16, 32, 128];

/// Each package's directory (relative to the repository root) and the
/// freedesktop name of its icon in the Breeze theme.
pub const PACKAGES: &[(&str, &str)] = &[
    ("xui-app/packages/archiver", "utilities-file-archiver"),
    // Config edits the registry tree.
    ("xui-app/packages/confd", "preferences-devices-tree"),
    ("xui-app/packages/counter", "applications-other"),
    ("xui-app/packages/docs", "help-browser"),
    ("xui-app/packages/editor", "accessories-text-editor"),
    // Fabric Monitor: a live view of the Messenger services and topics.
    ("xui-app/packages/fabricmon", "utilities-log-viewer"),
    ("xui-app/packages/files", "system-file-manager"),
    ("xui-app/packages/lazyrad", "applications-development"),
    ("xui-app/packages/lazyweb", "internet-web-browser"),
    // webd has no window: this is its tray and menu icon, a web page.
    ("xui-app/packages/webd", "text-html"),
    ("xui-app/packages/lazysky", "preferences-online-accounts"),
    ("xui-app/packages/mail", "internet-mail"),
    (
        "xui-app/packages/network",
        "preferences-system-network-ethernet",
    ),
    ("xui-app/packages/nettools", "network-server"),
    ("xui-app/packages/paint", "applications-graphics"),
    ("xui-app/packages/settings", "preferences-system"),
    ("xui-app/packages/sysmon", "utilities-system-monitor"),
    // CPU & Memory, the small gauge.
    ("xui-app/packages/widget", "cpu"),
    ("xui-app/packages/writer", "x-office-document"),
    // The user-package copy of the Counter (`org.lazy.counter`).
    ("tools/pkg/samples/counter", "applications-other"),
    ("games/doom/package", "applications-games"),
    ("xui-app/packages/calc", "accessories-calculator"),
    ("xui-app/packages/pdf", "application-pdf"),
    ("xui-app/packages/pictures", "image-x-generic"),
    ("xui-app/packages/traydemo", "applications-other"),
    ("xui-app/packages/volume", "multimedia-volume-control"),
    ("xui-app/packages/netstatus", "network-card"),
    ("xui-app/packages/netdrives", "folder-network"),
    ("xui-app/packages/golf", "applications-games"),
    ("xui-app/packages/video", "video-x-generic"),
    ("xui-app/packages/about", "computer"),
    ("xui-app/packages/removable", "drive-removable-media"),
    ("xui-app/packages/nes", "applications-games"),
    ("xui-app/packages/terminal", "utilities-terminal"),
    // Messenger Playground: Rhai scripts over Messenger.
    ("xui-app/packages/playground", "text-x-script"),
    // The webd demos and the attack harness's client (test fixtures).
    ("xui-app/packages/webddemo", "text-html"),
    ("xui-app/packages/webdbrowse", "text-html"),
    ("xui-app/packages/webdattack", "text-html"),
    // Notes and LazyWriter on LazyVM (LOS-02).
    ("xui-app/packages/notesj", "accessories-text-editor"),
    ("xui-app/packages/writerj", "x-office-document"),
    ("xui-app/packages/jarrun", "application-x-executable"),
    ("xui-app/packages/cursored", "input-mouse"),
];

/// The Breeze icon `name` drawn on a transparent `size` x `size` square.
pub fn render(name: &str, size: u32) -> Image {
    let side = size as i32;
    let rect = Rect::new(0, 0, side, side);
    let image = themed(name, size);
    let mut surface = Surface::new(size, size);
    surface.with_canvas(rect, |canvas| canvas.draw_image(&image, rect));
    let pixels = unpremultiply(surface.pixels());
    Image::from_rgba(size, size, pixels).expect("a surface's pixels match its size")
}

/// The Breeze icon `name` nearest `size` pixels, from the checked-in theme
/// tree (the same lookup the OS runs). Panics when the theme lacks it: add
/// the name to `tools/icons/names.txt` and render again.
fn themed(name: &str, size: u32) -> Image {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/icons");
    let mut lookup = Lookup::new(FsSource, vec![root.to_string_lossy().into_owned()]);
    let mut load = |size| {
        let path = lookup
            .find("breeze", name, size, 1)
            .filter(|path| path.ends_with(&format!("/{name}.png")))
            .unwrap_or_else(|| panic!("the breeze theme has no {name} (tools/icons/names.txt)"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        Image::decode_png(&bytes).unwrap_or_else(|e| panic!("{path}: {e:?}"))
    };
    // Some Breeze icons are a monochrome symbol at small sizes and a
    // full-colour picture above (devices' `computer` at 16 and 22): a
    // launcher is drawn from the smallest full-colour one instead.
    [size, 32, 48, 64, 128]
        .into_iter()
        .filter(|&side| side >= size)
        .map(&mut load)
        .find(|image| !symbol(image))
        .unwrap_or_else(|| load(size))
}

/// Whether `image` is a dark grey symbol (drawn in a light colour scheme's
/// text colour), which would vanish on a dark menu or taskbar.
fn symbol(image: &Image) -> bool {
    image
        .pixels()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[3] > 128)
        .all(|px| px[0].abs_diff(px[1]) < 8 && px[1].abs_diff(px[2]) < 8 && px[0] < 96)
}

/// The canvas keeps premultiplied RGBA; PNG stores straight alpha, so the
/// anti-aliased edges would otherwise come out too dark.
fn unpremultiply(premultiplied: &[u8]) -> Vec<u8> {
    let mut pixels = premultiplied.to_vec();
    for px in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(px[3]);
        if alpha != 0 && alpha != 255 {
            for channel in &mut px[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn repo_root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(3)
            .unwrap()
    }

    #[test]
    fn every_package_manifest_has_art() {
        let packages = repo_root().join("xui-app/packages");
        for entry in std::fs::read_dir(&packages).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            let dir = format!("xui-app/packages/{name}");
            assert!(
                PACKAGES.iter().any(|(known, _)| *known == dir),
                "{dir} has no entry in PACKAGES"
            );
        }
        for (dir, _) in PACKAGES {
            assert!(
                repo_root().join(dir).join("manifest.toml").is_file(),
                "{dir}"
            );
        }
    }

    #[test]
    fn every_icon_is_drawn_at_every_size() {
        for &(dir, name) in PACKAGES {
            for size in SIZES {
                let image = render(name, size);
                let pixels = image.pixels();
                let alpha = || pixels.as_chunks::<4>().0.iter().map(|px| px[3]);
                let area = (size * size) as usize;
                let inked = alpha().filter(|&a| a >= 128).count();
                // A Breeze icon is drawn to its own grid: some small ones are
                // a thin symbol, some fill the square.
                assert!(inked * 32 > area, "{dir} at {size}px is mostly empty");
            }
        }
    }

    /// A small launcher drawn from a monochrome symbol would vanish on a dark
    /// menu or taskbar.
    #[test]
    fn small_icons_are_full_colour() {
        for &(dir, name) in PACKAGES {
            for size in SIZES {
                assert!(!symbol(&themed(name, size)), "{dir}: {name} at {size}px");
            }
        }
    }

    /// A 128-pixel launcher drawn from a smaller picture would be blurred.
    #[test]
    fn the_largest_icon_is_drawn_from_a_picture_as_large() {
        for &(dir, name) in PACKAGES {
            let side = themed(name, 128).width();
            assert!(side >= 128, "{dir}: {name} is only {side}px in the theme");
        }
    }

    #[test]
    fn unpremultiply_restores_straight_alpha() {
        assert_eq!(unpremultiply(&[64, 32, 0, 128]), vec![128, 64, 0, 128]);
        assert_eq!(unpremultiply(&[0, 0, 0, 0]), vec![0, 0, 0, 0]);
        assert_eq!(unpremultiply(&[9, 8, 7, 255]), vec![9, 8, 7, 255]);
    }
}
