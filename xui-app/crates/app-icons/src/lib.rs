//! Every packaged app's icon, from the Breeze icon theme or the xui icon sets.
//!
//! A package must carry `icons/app-16.png`, `-32` and `-128`
//! (`docs/packages.md`); the desktop shows the 32-pixel one. They are checked
//! in, and this crate is how they are made: a package whose job has a
//! freedesktop icon name takes that icon from the Breeze theme the image
//! ships (`assets/icons/breeze`, rendered by `tools/icons/breeze`;
//! docs/icon-themes.md), so its launcher matches the menus and title bars; the rest
//! name a Global Village picture (`xui-icons`) or a Lucide outline on a tile
//! in the Global Village colours. `cargo run -p app-icons` rewrites them all.

use std::path::Path;

use icontheme::{FsSource, Lookup};
use xui_canvas::Surface;
use xui_core::backend::{Canvas, Rgba};
use xui_core::image::Image;
use xui_core::{draw_icon, Color, Lucide, Rect};
use xui_icons::{Icon, Palette, Tone};

/// The side lengths every package ships, in pixels.
pub const SIZES: [u32; 3] = [16, 32, 128];

/// What one package's icon shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Art {
    /// The freedesktop icon of this name from the Breeze theme.
    Theme(&'static str),
    /// A Global Village picture, in its own colours.
    Village(Icon),
    /// A Lucide outline in cream on an ink-edged tile of `Tone`.
    Lucide(Lucide, Tone),
}

/// Each package's directory (relative to the repository root) and its art.
pub const PACKAGES: &[(&str, Art)] = &[
    // The Archiver: Lucide `package` (a box) on a rose tile; the Global
    // Village archive picture is the Installer's.
    (
        "xui-app/packages/archiver",
        Art::Theme("utilities-file-archiver"),
    ),
    ("xui-app/packages/confd", Art::Village(Icon::Server)),
    (
        "xui-app/packages/counter",
        Art::Lucide(Lucide::Plus, Tone::Teal),
    ),
    ("xui-app/packages/docs", Art::Theme("help-browser")),
    ("xui-app/packages/editor", Art::Theme("accessories-text-editor")),
    ("xui-app/packages/fabricmon", Art::Village(Icon::PubSub)),
    ("xui-app/packages/files", Art::Theme("system-file-manager")),
    // LazyRAD (#532): a window on a teal tile, the form designer's look. The
    // checked-in PNGs are the package's own teal placeholders, drawn before
    // this entry; `cargo run -p app-icons` redraws them from it.
    (
        "xui-app/packages/lazyrad",
        Art::Lucide(Lucide::AppWindow, Tone::Teal),
    ),
    // LazyWeb: neither set has a globe; a link on a rose tile.
    (
        "xui-app/packages/lazyweb",
        Art::Theme("internet-web-browser"),
    ),
    // webd (docs/webd.md): Lucide `external-link` (a page with an arrow out of it) on a cobalt tile,
    // the colour of the web apps' engine family; it has no window, so this is its tray and menu icon.
    (
        "xui-app/packages/webd",
        Art::Lucide(Lucide::ExternalLink, Tone::Cobalt),
    ),
    // LazySky: a paper plane, Lucide `send`, on a cobalt tile.
    (
        "xui-app/packages/lazysky",
        Art::Lucide(Lucide::Send, Tone::Cobalt),
    ),
    // Mail: Lucide `mail`, the envelope, on a rose tile.
    (
        "xui-app/packages/mail",
        Art::Theme("internet-mail"),
    ),
    ("xui-app/packages/network", Art::Village(Icon::Network)),
    ("xui-app/packages/nettools", Art::Village(Icon::Modem)),
    ("xui-app/packages/paint", Art::Village(Icon::Image)),
    ("xui-app/packages/settings", Art::Theme("preferences-system")),
    ("xui-app/packages/sysmon", Art::Theme("utilities-system-monitor")),
    ("xui-app/packages/widget", Art::Village(Icon::Widget)),
    // LazyWriter: Lucide `file-text`, the outline its own toolbar uses for a
    // document (needs the xui pin with the formatting icons, issue #533).
    (
        "xui-app/packages/writer",
        Art::Theme("x-office-document"),
    ),
    // The user-package copy of the Counter (`org.lazy.counter`).
    (
        "tools/pkg/samples/counter",
        Art::Lucide(Lucide::Plus, Tone::Teal),
    ),
    ("games/doom/package", Art::Lucide(Lucide::Zap, Tone::Clay)),
    // The Calculator: neither set has one; a keypad grid on an amber tile.
    (
        "xui-app/packages/calc",
        Art::Theme("accessories-calculator"),
    ),
    // The PDF Viewer (docs/pdf-reader-plan.md): a page of text.
    (
        "xui-app/packages/pdf",
        Art::Theme("application-pdf"),
    ),
    // The Picture Viewer (docs/lazyrad-pictures.md): Lucide `image` on a teal
    // tile; the Global Village picture is Paint's.
    (
        "xui-app/packages/pictures",
        Art::Theme("image-x-generic"),
    ),
    // Tray Demo: Lucide `star` on an amber tile, unlike the `zap` outline it
    // puts in the tray, so a fallback to the package icon is visible.
    (
        "xui-app/packages/traydemo",
        Art::Lucide(Lucide::Star, Tone::Amber),
    ),
    // Volume: Lucide `volume-2` on a teal tile, the outline it shows in the tray.
    (
        "xui-app/packages/volume",
        Art::Lucide(Lucide::Volume2, Tone::Teal),
    ),
    // Network Status: Lucide `link` on a cobalt tile, as in the tray.
    (
        "xui-app/packages/netstatus",
        Art::Lucide(Lucide::Link, Tone::Cobalt),
    ),
    // Network Drives: a server's files, opened as a folder.
    (
        "xui-app/packages/netdrives",
        Art::Theme("folder-network"),
    ),
    // LazyGolf: a ball (Lucide `disc`) on a teal tile, the nearest to golf
    // either icon set has.
    (
        "xui-app/packages/golf",
        Art::Lucide(Lucide::Disc, Tone::Teal),
    ),
    // Video Player: scaffolded with a placeholder; pick its art.
    (
        "xui-app/packages/video",
        Art::Theme("video-x-generic"),
    ),
    // About LazyOS: Lucide `box` (a cube: the app is a 3D renderer) on a
    // teal tile.
    (
        "xui-app/packages/about",
        Art::Lucide(Lucide::Box, Tone::Teal),
    ),
    // Removable Drives: a stick has no outline in xui's set; the floppy is the
    // closest "storage" glyph (the tray item draws its own stick mask).
    (
        "xui-app/packages/removable",
        Art::Theme("drive-removable-media"),
    ),
    // NES: a play triangle on a clay tile, the games family's colour (Doom's
    // zap is the other one).
    (
        "xui-app/packages/nes",
        Art::Lucide(Lucide::Play, Tone::Clay),
    ),
    // The Terminal: the Global Village terminal picture, as LazyShell's
    // launcher drew it before the Terminal was a package.
    ("xui-app/packages/terminal", Art::Theme("utilities-terminal")),
    // Messenger Playground: Lucide `code`, a script, on a teal tile.
    (
        "xui-app/packages/playground",
        Art::Lucide(Lucide::Code, Tone::Teal),
    ),
    // Web View Demo: scaffolded with a placeholder; pick its art.
    (
        "xui-app/packages/webddemo",
        Art::Lucide(Lucide::AppWindow, Tone::Teal),
    ),
    // Web View Test: scaffolded with a placeholder; pick its art.
    (
        "xui-app/packages/webdbrowse",
        Art::Lucide(Lucide::AppWindow, Tone::Teal),
    ),
    // Web Attack Probe: the malicious client of webd's attack harness (a test fixture).
    (
        "xui-app/packages/webdattack",
        Art::Lucide(Lucide::AppWindow, Tone::Teal),
    ),
    // Notes on LazyVM (LOS-02): the Global Village document, the Editor's
    // picture before it took Breeze's text editor.
    ("xui-app/packages/notesj", Art::Village(Icon::Document)),
    // LazyWriter on LazyVM (LOS-02): the outline LazyWriter had before it
    // took Breeze's office document.
    (
        "xui-app/packages/writerj",
        Art::Lucide(Lucide::FileText, Tone::Cobalt),
    ),
    // Cursor Studio: scaffolded with a placeholder; pick its art.
    (
        "xui-app/packages/cursored",
        Art::Lucide(Lucide::AppWindow, Tone::Teal),
    ),
];

/// `art` drawn on a transparent `size` x `size` square.
pub fn render(art: Art, size: u32) -> Image {
    let side = size as i32;
    let rect = Rect::new(0, 0, side, side);
    let mut surface = Surface::new(size, size);
    let themed = match art {
        Art::Theme(name) => Some(themed(name, size)),
        _ => None,
    };
    surface.with_canvas(rect, |canvas| match art {
        Art::Theme(_) => {
            if let Some(image) = &themed {
                canvas.draw_image(image, rect);
            }
        }
        Art::Village(icon) => xui_icons::draw(canvas, icon, rect, &Palette::GLOBAL_VILLAGE),
        Art::Lucide(outline, tone) => {
            let palette = Palette::GLOBAL_VILLAGE;
            // Inset by half the edge so the stroke stays inside the square.
            let edge = (side as f32 / 16.0).max(1.0);
            let half = (edge / 2.0).ceil() as i32;
            let tile = Rect::new(half, half, side - half, side - half);
            let radius = side as f32 / 5.0;
            canvas.fill_rounded_rect(tile, radius, color(palette.get(tone)));
            canvas.stroke_rounded_rect(tile, radius, color(palette.get(Tone::Ink)), edge);
            let pad = side / 5;
            let glyph = Rect::new(pad, pad, side - pad, side - pad);
            draw_icon(canvas, outline, glyph, color(palette.get(Tone::Chalk)), 96);
        }
    });
    let pixels = unpremultiply(surface.pixels());
    Image::from_rgba(size, size, pixels).expect("a surface's pixels match its size")
}

/// The Breeze icon `name` nearest `size` pixels, from the checked-in theme
/// tree (the same lookup the OS runs). Panics when the theme lacks it: add
/// the name to `tools/icons/names.txt` and render again.
fn themed(name: &str, size: u32) -> Image {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../assets/icons");
    let mut lookup = Lookup::new(FsSource, vec![root.to_string_lossy().into_owned()]);
    let path = lookup
        .find("breeze", name, size, 1)
        .filter(|path| path.ends_with(&format!("/{name}.png")))
        .unwrap_or_else(|| panic!("the breeze theme has no {name} (tools/icons/names.txt)"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    Image::decode_png(&bytes).unwrap_or_else(|e| panic!("{path}: {e:?}"))
}

/// The opaque colour of a palette entry (every tone used here is opaque).
fn color(rgba: Rgba) -> Color {
    Color::rgb(rgba.r, rgba.g, rgba.b)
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
        for &(dir, art) in PACKAGES {
            for size in SIZES {
                let image = render(art, size);
                let pixels = image.pixels();
                let alpha = || pixels.as_chunks::<4>().0.iter().map(|px| px[3]);
                let area = (size * size) as usize;
                let inked = alpha().filter(|&a| a >= 128).count();
                // A Breeze icon is drawn to its own grid: some small ones are
                // a thin symbol, some fill the square.
                let themed = matches!(art, Art::Theme(_));
                let least = if themed { 32 } else { 8 };
                assert!(inked * least > area, "{dir} at {size}px is mostly empty");
                assert!(
                    themed || alpha().any(|a| a == 0),
                    "{dir} at {size}px has no transparent edge"
                );
            }
        }
    }

    #[test]
    fn unpremultiply_restores_straight_alpha() {
        assert_eq!(unpremultiply(&[64, 32, 0, 128]), vec![128, 64, 0, 128]);
        assert_eq!(unpremultiply(&[0, 0, 0, 0]), vec![0, 0, 0, 0]);
        assert_eq!(unpremultiply(&[9, 8, 7, 255]), vec![9, 8, 7, 255]);
    }
}
