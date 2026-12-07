//! The window-stack part of a composition: background, desktop, windows,
//! panels. Free of compositor state so a self-test can compose a scene in
//! full and in pieces and compare them (the partial repaints of `partial.rs`
//! must leave the same pixels).

use alloc::vec;
use alloc::vec::Vec;
use user::messenger::display::{Canvas, Rect};

use super::region::Region;
use super::render::{alt_tab_panel, draw_alt_tab, draw_chromeless, draw_surface, has_pixels};
use super::shell::AltTab;
use super::surface::Surface;
use super::theme::{background, scale, set_scale};
use super::window::test_surface;

/// Compose into `screen` what `damage` shows of the background, the desktop
/// surface, every visible window in z-order (`focused` gets the focus
/// colours) and the shell's panels; `alt_tab` only tells which area its
/// overlay hides, it is drawn by the caller after any drag & drop feedback.
pub(super) fn compose_scene(
    screen: &mut Canvas,
    surfaces: &[Surface],
    focused: Option<u64>,
    alt_tab: Option<&AltTab>,
    damage: Rect,
) {
    let dims = (screen.width(), screen.height());
    let alt_tab = alt_tab
        .and_then(|tab| alt_tab_panel(dims, surfaces, tab))
        .unwrap_or(Rect::new(0, 0, 0, 0));
    let windows = || {
        surfaces
            .iter()
            .filter(|surface| surface.is_window() && !surface.minimized)
    };
    // Panels with pixels, in creation (paint) order; one without pixels
    // shows nothing and hides nothing.
    let panels = || {
        surfaces
            .iter()
            .filter(|surface| surface.is_panel() && has_pixels(surface))
    };
    // Everything opaque above the windows.
    let overlays = |region: &mut Region| {
        region.subtract(alt_tab);
        for panel in panels() {
            region.subtract(panel.window());
        }
    };
    let desktop = surfaces.iter().find(|surface| surface.is_desktop());
    // The desktop hides the background only where it really has pixels.
    let desktop_area = desktop
        .filter(|surface| has_pixels(surface))
        .map(Surface::window);

    // Background: only where no desktop, window or overlay lies on top.
    let mut visible = Region::new(damage);
    overlays(&mut visible);
    for window in windows() {
        visible.subtract(window.window());
    }
    if let Some(area) = desktop_area {
        visible.subtract(area);
    }
    for piece in visible.rects() {
        screen.fill(*piece, *piece, background());
    }
    // The desktop paints above the background and below every window.
    if let Some(desktop) = desktop {
        let mut visible = Region::new(desktop.window().intersect(damage));
        overlays(&mut visible);
        for window in windows() {
            visible.subtract(window.window());
        }
        for piece in visible.rects() {
            draw_chromeless(screen, desktop, *piece);
        }
    }
    // Windows bottom-up, each clipped to what the windows and overlays
    // above it leave visible.
    for (index, surface) in windows().enumerate() {
        let mut visible = Region::new(surface.window().intersect(damage));
        overlays(&mut visible);
        for above in windows().skip(index + 1) {
            visible.subtract(above.window());
        }
        for piece in visible.rects() {
            draw_surface(screen, surface, focused == Some(surface.id), *piece);
        }
    }
    // Panels above every window, in creation order, below Alt+Tab.
    for (index, panel) in panels().enumerate() {
        let mut visible = Region::new(panel.window().intersect(damage));
        visible.subtract(alt_tab);
        for above in panels().skip(index + 1) {
            visible.subtract(above.window());
        }
        for piece in visible.rects() {
            draw_chromeless(screen, panel, *piece);
        }
    }
}

// 520 x 240 x 4 bytes stays under 512 KiB, the heap's size class below 1 MiB
// (the canvases are freed onto a free list, never returned), and is wide
// enough that the Alt+Tab panel still changes width at scale 2 (its width is
// clamped to the screen less a margin).
const W: i32 = 520;
const H: i32 = 240;

/// Compose `rect` of the scene (and the Alt+Tab overlay when `tab` is open)
/// into `buf`, a `W` x `H` canvas.
fn paint(
    buf: &mut [u8],
    surfaces: &[Surface],
    focused: Option<u64>,
    tab: Option<&AltTab>,
    rect: Rect,
) {
    // SAFETY: `buf` holds `W * H * 4` bytes and outlives the canvas, which is
    // the only thing touching it while it lives.
    let mut screen = unsafe { Canvas::new(buf.as_mut_ptr() as u64, W, H) };
    compose_scene(&mut screen, surfaces, focused, tab, rect);
    if let Some(tab) = tab {
        draw_alt_tab(&mut screen, surfaces, tab, rect);
    }
}

/// The whole screen composed in one pass.
fn full(surfaces: &[Surface], focused: Option<u64>, tab: Option<&AltTab>) -> Vec<u8> {
    let mut buf = vec![0u8; (W * H * 4) as usize];
    paint(&mut buf, surfaces, focused, tab, Rect::new(0, 0, W, H));
    buf
}

/// `base` with only `rects` recomposed for the new state.
fn patched(
    mut base: Vec<u8>,
    surfaces: &[Surface],
    focused: Option<u64>,
    tab: Option<&AltTab>,
    rects: &[Rect],
) -> Vec<u8> {
    for rect in rects {
        paint(&mut base, surfaces, focused, tab, *rect);
    }
    base
}

/// A 120 x 80 window at (`x`, `y`) showing `pixels`: a window still waiting
/// for its buffer draws a spinner that follows the clock, which no two
/// compositions would share.
fn window_at(id: u64, x: i32, y: i32, title: &str, pixels: &[u8]) -> Surface {
    let mut surface = test_surface(id, false, false);
    (surface.x, surface.y, surface.w, surface.h) = (x, y, 120, 80);
    (surface.pixels, surface.bytes) = (pixels.as_ptr() as u64, pixels.len() as u64);
    (surface.buf_w, surface.buf_h) = (120, 80);
    surface.title = title.into();
    surface
}

fn tab_of(selected: usize) -> AltTab {
    AltTab {
        order: vec![1, 2],
        selected,
    }
}

/// The partial repaints of `partial.rs` against a full composition, byte for
/// byte, at the current scale. Returns the number of the first case that
/// differs, or 0.
fn partial_cases() -> u32 {
    let pixels: Vec<u8> = (0..120 * 80 * 4).map(|i| (i * 7 % 251) as u8).collect();
    let s1 = window_at(1, 20, 20, "one", &pixels);
    let s2 = window_at(2, 90, 60, "two", &pixels);
    let dims = (W, H);
    let mut surfaces = vec![s1, s2];

    // 1. Focus moves from window 1 to window 2, which already was on top:
    // only the two frames change.
    let base = full(&surfaces, Some(1), None);
    let frames: Vec<Rect> = surfaces.iter().flat_map(|s| s.chrome_rects()).collect();
    if patched(base, &surfaces, Some(2), None, &frames) != full(&surfaces, Some(2), None) {
        return 1;
    }

    // 2. Window 1 is raised over window 2: its whole rectangle, and the old
    // top window's frame.
    let base = full(&surfaces, Some(2), None);
    surfaces.reverse();
    let mut rects = vec![surfaces[1].window()];
    rects.extend(surfaces[0].chrome_rects());
    if patched(base, &surfaces, Some(1), None, &rects) != full(&surfaces, Some(1), None) {
        return 2;
    }

    // 3. A retitle repaints the title bar.
    let base = full(&surfaces, Some(1), None);
    surfaces[1].title = "a much longer title than before".into();
    let bar = [surfaces[1].title_bar()];
    if patched(base, &surfaces, Some(1), None, &bar) != full(&surfaces, Some(1), None) {
        return 3;
    }

    // 4-6. Alt+Tab opens, moves on and closes: only its panel changes.
    let panel = |tab: &AltTab, surfaces: &[Surface]| alt_tab_panel(dims, surfaces, tab);
    let (first, second) = (tab_of(0), tab_of(1));
    let area = panel(&first, &surfaces).unwrap_or_default();
    let base = full(&surfaces, Some(1), None);
    let open = patched(base, &surfaces, Some(1), Some(&first), &[area]);
    if open != full(&surfaces, Some(1), Some(&first)) {
        return 4;
    }
    let next = patched(open, &surfaces, Some(1), Some(&second), &[area]);
    if next != full(&surfaces, Some(1), Some(&second)) {
        return 5;
    }
    if patched(next, &surfaces, Some(1), None, &[area]) != full(&surfaces, Some(1), None) {
        return 6;
    }

    // 7. A retitle while the overlay is open shrinks the panel: the old and
    // the new panel and the title bar repaint.
    let base = full(&surfaces, Some(1), Some(&first));
    surfaces[1].title = "s".into();
    let after = panel(&first, &surfaces).unwrap_or_default();
    if after == area {
        // The case tests a panel that changed size.
        return 7;
    }
    let rects = [area.union(after), surfaces[1].title_bar()];
    if patched(base, &surfaces, Some(1), Some(&first), &rects)
        != full(&surfaces, Some(1), Some(&first))
    {
        return 7;
    }
    0
}

/// Boot check that the partial repaints (title, Alt+Tab panel, focus frame)
/// leave the pixels a full composition would, at scale 1 and 2:
/// `XUID:PARTIAL:PASS` or `XUID:PARTIAL:FAIL scale=<s>`.
pub(super) fn selftest_partial_repaint() -> &'static str {
    let saved = scale() as u32;
    let mut failed = 0;
    for at in [1u32, 2] {
        set_scale(at);
        if partial_cases() != 0 && failed == 0 {
            failed = at;
        }
    }
    set_scale(saved);
    match failed {
        0 => "XUID:PARTIAL:PASS\n",
        1 => "XUID:PARTIAL:FAIL scale=1\n",
        _ => "XUID:PARTIAL:FAIL scale=2\n",
    }
}
