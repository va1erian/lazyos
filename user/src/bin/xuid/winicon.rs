//! Window icons (`SetIcon`/`GetIcon`, methods 50 and 51; docs/icon-themes.md).
//!
//! A client hands the compositor a small straight-alpha RGBA square, which
//! is drawn at the left of its title bar; the shell reads it back for the
//! taskbar entry. The pixels come from any client, so their size is checked
//! before anything is stored, and the copy drawn in the chrome is scaled
//! once, when it is set, not on every frame.

use alloc::vec;
use alloc::vec::Vec;
use libmessenger::server::{Caller, Fault};
use user::messenger::display::{wire, Canvas, Color, Rect};
use user::messenger::errno;

use super::compositor::Compositor;
use super::protocol::refuse;
use super::surface::Surface;
use super::theme::{px, title_h};
use super::window::surface_by_id;

/// The largest side `SetIcon` accepts (a 16-pixel icon at scale 4).
pub(super) const MAX_SIDE: u32 = 64;
/// The icon's side in the title bar, in design pixels.
pub(super) const TITLE_ICON: i32 = 16;

/// A window's icon: what the client sent, and that scaled to the title bar.
pub(super) struct WinIcon {
    pub(super) side: u32,
    pub(super) rgba: Vec<u8>,
    /// `rgba` resampled to `drawn_side` pixels square.
    drawn: Vec<u8>,
    drawn_side: i32,
}

/// Why `SetIcon` refuses: `side` over [`MAX_SIDE`] or a pixel count that
/// does not match it.
pub(super) fn check(side: u32, pixels: &[u8]) -> Result<(), i64> {
    let expected = (side as usize)
        .checked_mul(side as usize)
        .and_then(|n| n.checked_mul(4));
    if side > MAX_SIDE || expected != Some(pixels.len()) {
        return Err(errno::EINVAL);
    }
    Ok(())
}

impl WinIcon {
    /// The icon for a validated `side` x `side` square, drawn `drawn` pixels.
    pub(super) fn new(side: u32, rgba: Vec<u8>, drawn: i32) -> WinIcon {
        let scaled = resample(&rgba, side as usize, drawn.max(1) as usize);
        WinIcon {
            side,
            rgba,
            drawn: scaled,
            drawn_side: drawn.max(1),
        }
    }
}

/// `src` (`from` pixels square, RGBA) as `to` pixels square: each target
/// pixel averages the source pixels it covers (weighted by alpha, so
/// transparent neighbours do not darken edges), or takes the nearest one
/// when scaling up.
fn resample(src: &[u8], from: usize, to: usize) -> Vec<u8> {
    let mut out = vec![0u8; to * to * 4];
    if from == 0 {
        return out;
    }
    for ty in 0..to {
        let (y0, y1) = span(ty, from, to);
        for tx in 0..to {
            let (x0, x1) = span(tx, from, to);
            let mut sum = [0u32; 4];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let p = &src[(sy * from + sx) * 4..][..4];
                    let a = u32::from(p[3]);
                    for c in 0..3 {
                        sum[c] += u32::from(p[c]) * a;
                    }
                    sum[3] += a;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let dst = &mut out[(ty * to + tx) * 4..][..4];
            for c in 0..3 {
                dst[c] = sum[c].checked_div(sum[3]).unwrap_or(0) as u8;
            }
            dst[3] = (sum[3] / n.max(1)) as u8;
        }
    }
    out
}

/// The source rows (or columns) target pixel `t` of `to` covers in `from`:
/// at least one.
fn span(t: usize, from: usize, to: usize) -> (usize, usize) {
    let start = t * from / to;
    let end = ((t + 1) * from).div_ceil(to).clamp(start + 1, from);
    (start, end)
}

/// Draw `surface`'s icon at the left of its title bar; the x where the
/// title text starts (after the icon, or the plain margin without one).
pub(super) fn draw_title_icon(screen: &mut Canvas, surface: &Surface, clip: Rect) -> i32 {
    let margin = surface.x + px(8);
    let Some(icon) = surface.app_icon.as_ref() else {
        return margin;
    };
    let side = px(TITLE_ICON);
    let top = surface.y + (title_h() - side) / 2;
    // A scale change since `SetIcon`: draw the nearest pixels instead.
    let (pixels, n) = if icon.drawn_side == side {
        (icon.drawn.as_slice(), side as usize)
    } else {
        (icon.rgba.as_slice(), icon.side as usize)
    };
    for y in 0..side {
        let sy = y as usize * n / side as usize;
        for x in 0..side {
            let sx = x as usize * n / side as usize;
            let Some(p) = pixels.get((sy * n + sx) * 4..(sy * n + sx) * 4 + 4) else {
                continue;
            };
            let color = Color::rgb(p[0], p[1], p[2]);
            screen.blend_pixel(margin + x, top + y, color, p[3], clip);
        }
    }
    margin + side + px(5)
}

impl Compositor {
    /// `SetIcon`: store (or clear) a window's icon, repaint its chrome and
    /// tell the shell.
    pub(super) fn set_icon(
        &mut self,
        cx: &Caller,
        id: u64,
        side: u32,
        pixels: Vec<u8>,
    ) -> Result<(), Fault> {
        let Some(surface) = surface_by_id(&self.surfaces, id) else {
            return Err(refuse(errno::ENOENT));
        };
        if surface.owner != cx.sender {
            return Err(refuse(errno::EACCES));
        }
        check(side, &pixels).map_err(refuse)?;
        // Chromeless surfaces have no title bar; an unchanged icon (an app
        // sending it again) costs no repaint and no shell round trip.
        let same = match &surface.app_icon {
            Some(icon) => icon.side == side && icon.rgba == pixels,
            None => side == 0,
        };
        if !surface.is_window() || same {
            return Ok(());
        }
        let bar = surface.title_bar();
        let icon = (side > 0).then(|| WinIcon::new(side, pixels, px(TITLE_ICON)));
        if let Some(surface) = self.surfaces.iter_mut().find(|s| s.id == id) {
            surface.app_icon = icon;
        }
        self.notify_surface(id, wire::CHANGE_ICON);
        // Only the title bar shows it (Alt+Tab lists titles alone).
        self.repaint(bar);
        Ok(())
    }

    /// `GetIcon` (shell-only): a window's icon as it was set.
    pub(super) fn get_icon(&mut self, cx: &Caller, id: u64) -> Result<wire::GetIconReply, Fault> {
        self.require_shell(cx)?;
        let Some(surface) = surface_by_id(&self.surfaces, id) else {
            return Err(refuse(errno::ENOENT));
        };
        Ok(surface
            .app_icon
            .as_ref()
            .map_or_else(wire::GetIconReply::default, |icon| wire::GetIconReply {
                side: icon.side,
                pixels: icon.rgba.clone(),
            }))
    }
}

/// Boot check of the icon rules: `XUID:WINICON:PASS` or `XUID:WINICON:FAIL`.
pub(super) fn selftest_icons() -> &'static str {
    let opaque = |side: usize| vec![255u8; side * side * 4];
    let half = {
        // A 2x2 icon: one opaque red pixel, three transparent ones.
        let mut p = vec![0u8; 16];
        p[..4].copy_from_slice(&[255, 0, 0, 255]);
        p
    };
    let down = resample(&half, 2, 1);
    let up = resample(&half, 2, 4);
    let ok = check(16, &opaque(16)).is_ok()
        && check(0, &[]).is_ok()
        && check(MAX_SIDE, &opaque(MAX_SIDE as usize)).is_ok()
        && check(MAX_SIDE + 1, &opaque(MAX_SIDE as usize + 1)).is_err()
        && check(16, &opaque(15)).is_err()
        && check(u32::MAX, &[]).is_err()
        // Averaging keeps the colour and quarters the alpha.
        && down == [255, 0, 0, 63]
        // Scaling up repeats pixels: the top-left 2x2 block is the red one.
        && up[..4] == [255, 0, 0, 255]
        && up[(4 + 1) * 4..][..4] == [255, 0, 0, 255]
        && up[2 * 4 + 3] == 0
        && resample(&opaque(48), 48, 16) == opaque(16);
    if ok {
        "XUID:WINICON:PASS\n"
    } else {
        "XUID:WINICON:FAIL\n"
    }
}
