//! Partial repaints for changes that touch a small part of the screen: a
//! retitled window, the Alt+Tab panel, a focus change. Each repaints only the
//! rectangles whose pixels can differ, instead of the whole screen.

use user::messenger::display::Rect;

use super::compositor::Compositor;
use super::render::alt_tab_panel;
use super::shell::AltTab;
use super::window::surface_by_id;

impl Compositor {
    /// Where the Alt+Tab panel for `tab` is drawn; `None` for an empty cycle.
    pub(super) fn alt_tab_rect(&self, tab: &AltTab) -> Option<Rect> {
        let dims = (self.screen.width(), self.screen.height());
        alt_tab_panel(dims, &self.surfaces, tab)
    }

    /// The panel of the open Alt+Tab overlay, if any.
    pub(super) fn open_alt_tab_rect(&self) -> Option<Rect> {
        self.alt_tab.as_ref().and_then(|tab| self.alt_tab_rect(tab))
    }

    /// Repaint the Alt+Tab panel as it was (`before`) and as it is now: the
    /// union of the two, so a panel that moved or resized leaves no remnant.
    pub(super) fn repaint_alt_tab(&mut self, before: Option<Rect>) {
        let now = self.open_alt_tab_rect();
        if let Some(rect) = before.zip(now).map(|(a, b)| a.union(b)).or(before).or(now) {
            self.repaint(rect);
        }
    }

    /// Repaint the frame of window `id` (title bar and the focus-coloured
    /// border lines), the only pixels a focus change alters in a window whose
    /// stacking did not change. Nothing for a minimized or unknown surface.
    pub(super) fn repaint_chrome(&mut self, id: u64) {
        let Some(surface) = surface_by_id(&self.surfaces, id).filter(|s| !s.minimized) else {
            return;
        };
        let strips = surface.chrome_rects();
        self.repaint_rects(&strips);
    }

    /// Repaint what a focus change to `id` altered (docs/performance-plan.md
    /// P3.5): `id`'s whole window when it was `covered` (it was hidden or
    /// something painted above it) and only its frame when just the focus
    /// colours changed, plus the frame of the window that lost focus. Nothing
    /// for a click on the focused top window.
    pub(super) fn repaint_focus_change(&mut self, id: u64, before: Option<u64>, covered: bool) {
        let raised = surface_by_id(&self.surfaces, id).map(|surface| surface.window());
        match raised {
            Some(window) if covered => self.repaint(window),
            Some(_) if before != Some(id) => self.repaint_chrome(id),
            _ => {}
        }
        if let Some(old) = before.filter(|old| *old != id) {
            self.repaint_chrome(old);
        }
    }

    /// Whether a visible window above `surfaces[index]` overlaps it, so that
    /// raising it changes pixels beyond its frame.
    pub(super) fn covered_at(&self, index: usize) -> bool {
        let window = self.surfaces[index].window();
        self.surfaces[index + 1..].iter().any(|above| {
            above.is_window() && !above.minimized && !above.window().intersect(window).is_empty()
        })
    }

    /// Whether raising window `id` changes pixels beyond its frame: it is
    /// hidden, or a visible window is painted over part of it.
    pub(super) fn raise_changes_content(&self, id: u64) -> bool {
        let Some(index) = self.surfaces.iter().position(|s| s.id == id) else {
            return false;
        };
        self.surfaces[index].minimized || self.covered_at(index)
    }

    /// Focus `id` like [`Compositor::restore_and_focus`] and repaint only what
    /// that changed.
    pub(super) fn focus_and_repaint(&mut self, id: u64) {
        // A window still flying in lands (and repaints) first, so the
        // hidden-or-covered test below sees its final state.
        self.finish_opening();
        let before = self.focused;
        let covered = self.raise_changes_content(id);
        self.restore_and_focus(id);
        self.repaint_focus_change(id, before, covered);
    }
}
