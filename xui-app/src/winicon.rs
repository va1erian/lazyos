//! The icon a desktop app shows in its title bar and taskbar entry
//! (`SetIcon`, docs/icon-themes.md).
//!
//! An app that names a freedesktop icon (`xui_app::app(..).icon("...")`)
//! gets that icon from the icon theme; otherwise a packaged app gets its
//! package's own (`icons/app-16.png` beside the `bin/` it runs from, or
//! `app-32.png` on a HiDPI desktop). Either file is read once at start with
//! a size cap and its PNG header checked before decoding, and a missing or
//! bad one just leaves the window without an icon.

use std::io::Read;
use std::path::{Path, PathBuf};

use xui_core::image::Image;

/// The title bar icon's side, in design pixels (xuid's `TITLE_ICON`).
const TITLE_ICON: u32 = 16;
/// The largest side `SetIcon` takes (xuid's `MAX_SIDE`).
const MAX_SIDE: u32 = 64;
/// Most bytes read from one icon file.
const MAX_BYTES: u64 = 64 * 1024;
/// The largest side of a themed picture an app draws itself (an icon view's
/// tile at a 2x scale takes Breeze's 128 px pictures).
pub(crate) const MAX_PICTURE_SIDE: u32 = 128;
/// Most bytes read from one such picture.
const MAX_PICTURE_BYTES: u64 = 256 * 1024;
/// The theme an app icon is looked up in: application icons are full-colour
/// pictures, the same in the light and the dark theme.
const APP_THEME: &str = "breeze";
/// The PNG signature followed by the `IHDR` chunk's length and type.
const PNG_HEAD: [u8; 16] = [
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R',
];

/// A resolved window icon: its file, side and straight RGBA.
pub struct Found {
    pub path: PathBuf,
    pub side: u32,
    pub rgba: Vec<u8>,
}

/// The window icon for UI `scale`: the themed icon `name` when given, else
/// the running package's own. `Err` says where it looked (for the trace).
pub fn resolve(name: Option<&str>, scale: u32) -> Result<Found, String> {
    let px = TITLE_ICON * scale.max(1);
    let path = match name {
        Some(name) => themed(name, scale.max(1)).ok_or_else(|| format!("theme name={name}"))?,
        None => {
            let exe = std::env::current_exe().map_err(|_| String::from("exe=unknown"))?;
            package_icon(&exe, px).ok_or_else(|| format!("exe={}", exe.display()))?
        }
    };
    let image = load(&path).ok_or_else(|| format!("bad={}", path.display()))?;
    Ok(Found {
        path,
        side: image.width(),
        rgba: image.pixels().to_vec(),
    })
}

/// The themed icon `name` at the title bar size, from the user's themes and
/// then the system's.
fn themed(name: &str, scale: u32) -> Option<PathBuf> {
    let home = std::env::var("HOME").ok();
    let mut lookup = icontheme::Lookup::system(home.as_deref());
    lookup
        .find(APP_THEME, name, TITLE_ICON, scale)
        .map(PathBuf::from)
}

/// The package icon nearest `px` for the program at `exe`
/// (`<install>/bin/<name>`, icons in `<install>/icons/`): `app-16.png` up to
/// 16 pixels, else `app-32.png`.
fn package_icon(exe: &Path, px: u32) -> Option<PathBuf> {
    let icons = exe.parent()?.parent()?.join("icons");
    let wanted = if px <= 16 { "app-16.png" } else { "app-32.png" };
    [wanted, "app-32.png", "app-16.png"]
        .iter()
        .map(|name| icons.join(name))
        .find(|path| path.is_file())
}

/// Read and decode the PNG at `path`, refusing big files and sides over
/// [`MAX_SIDE`] before decoding.
pub(crate) fn load(path: &Path) -> Option<Image> {
    load_capped(path, MAX_SIDE, MAX_BYTES)
}

/// [`load`] for a picture up to [`MAX_PICTURE_SIDE`], which an app draws
/// itself and never sends to the compositor.
pub(crate) fn load_picture(path: &Path) -> Option<Image> {
    load_capped(path, MAX_PICTURE_SIDE, MAX_PICTURE_BYTES)
}

/// Read and decode the square PNG at `path`, refusing files over `max_bytes`
/// and sides over `max_side` before decoding.
fn load_capped(path: &Path, max_side: u32, max_bytes: u64) -> Option<Image> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > max_bytes || !square_png_within(&bytes, max_side) {
        return None;
    }
    Image::decode_png(&bytes).ok()
}

/// Whether `bytes` start like a square PNG of side `1..=MAX_SIDE`.
#[cfg(test)]
fn square_png(bytes: &[u8]) -> bool {
    square_png_within(bytes, MAX_SIDE)
}

/// Whether `bytes` start like a square PNG of side `1..=max_side`.
fn square_png_within(bytes: &[u8], max_side: u32) -> bool {
    if bytes.len() < 24 || bytes[..16] != PNG_HEAD {
        return false;
    }
    let side =
        |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let (width, height) = (side(16), side(20));
    width == height && (1..=max_side).contains(&width)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = PNG_HEAD.to_vec();
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes
    }

    #[test]
    fn only_small_square_pngs_pass() {
        assert!(square_png(&header(16, 16)));
        assert!(square_png(&header(64, 64)));
        assert!(!square_png(&header(65, 65)));
        assert!(!square_png(&header(16, 32)));
        assert!(!square_png(&header(0, 0)));
        assert!(!square_png(&header(16, 16)[..20]));
    }

    #[test]
    fn a_package_icon_sits_beside_the_bin_directory() {
        let root = std::env::temp_dir().join(format!("xui_winicon_{}", std::process::id()));
        let icons = root.join("icons");
        std::fs::create_dir_all(&icons).unwrap();
        std::fs::write(icons.join("app-32.png"), b"x").unwrap();
        let exe = root.join("bin").join("app.elf");
        assert_eq!(package_icon(&exe, 16), Some(icons.join("app-32.png")));
        std::fs::write(icons.join("app-16.png"), b"x").unwrap();
        assert_eq!(package_icon(&exe, 16), Some(icons.join("app-16.png")));
        assert_eq!(package_icon(&exe, 32), Some(icons.join("app-32.png")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
