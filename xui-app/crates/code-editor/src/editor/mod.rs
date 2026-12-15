#![forbid(unsafe_code)]

//! The [`Editor`] widget: a single `NodeKind::Custom` xui node with a painter
//! and an event mapper.
//!
//! The widget owns a [`Control`], the shared [`EditorState`] and the app's
//! `on_change` mapper. Everything the app configures goes through this type;
//! the pure buffer, view and edit rules live in their own modules.

use std::cell::RefCell;
use std::rc::Rc;

use xui_core::app::Ui;
use xui_core::backend::{Cursor, NodeKind, NodeSpec, Result, WidgetId};
use xui_core::geometry::Rect;

mod find;
mod navigation;
mod text;

#[cfg(test)]
mod tests;

use crate::events;
use crate::lexer::Highlighter;
use crate::options::Options;
use crate::paint;
use crate::platform;
use crate::platform::Clipboard;
use crate::state::{EditorState, Effect};
use crate::theme::EditorTheme;

/// How often the caret blinks, in milliseconds.
const BLINK_MS: u32 = 500;

/// Maps the new text to an optional app message.
type ChangeMapper<M> = Box<dyn Fn(&str) -> Option<M>>;

/// A code editor on a custom xui node.
pub struct Editor<M: 'static> {
    control: xui_core::widget::Control<M>,
    state: Rc<RefCell<EditorState>>,
    on_change: Rc<RefCell<Option<ChangeMapper<M>>>>,
}

impl<M: 'static> Editor<M> {
    /// Creates an editor at `bounds` with the default options.
    pub fn new(ui: &Ui<M>, bounds: Rect) -> Result<Editor<M>> {
        Editor::with_options(ui, bounds, Options::default())
    }

    /// Creates an editor at `bounds` with `options`.
    pub fn with_options(ui: &Ui<M>, bounds: Rect, options: Options) -> Result<Editor<M>> {
        let control = xui_core::widget::Control::new(
            ui,
            &NodeSpec::new(NodeKind::Custom, bounds)
                .tab_stop()
                .wants_tab(),
        )?;
        ui.set_cursor(control.id(), Cursor::Text);

        let state = Rc::new(RefCell::new(EditorState::new(
            "",
            options,
            platform::clipboard(ui),
        )));
        let on_change: Rc<RefCell<Option<ChangeMapper<M>>>> = Rc::new(RefCell::new(None));

        {
            let state = Rc::clone(&state);
            let theme = ui.theme_handle();
            control.set_painter(Rc::new(move |canvas| {
                let xui_theme = theme.get();
                let editor_theme = EditorTheme::from_theme(xui_theme);
                let state = state.borrow();
                paint::paint(canvas, &state, &editor_theme, &xui_theme);
            }));
        }
        {
            let state = Rc::clone(&state);
            let on_change = Rc::clone(&on_change);
            let ui = ui.clone();
            let id = control.id();
            control.on_events(move |event| {
                // In design mode the form editor handles input, not the widget.
                if ui.is_design_mode() && event.is_input() {
                    return None;
                }
                let (outcome, effects) = {
                    let mut state = state.borrow_mut();
                    let outcome = events::handle(&mut state, &ui, id, event);
                    (outcome, std::mem::take(&mut state.effects))
                };
                // Outside the borrow: these calls deliver events straight back
                // into this mapper (see `Effect`).
                for effect in effects {
                    match effect {
                        Effect::Focus => ui.focus(id),
                        Effect::Capture => ui.set_capture(id),
                        Effect::ReleaseCapture => ui.release_capture(),
                    }
                }
                let outcome = outcome?;
                ui.invalidate(id);
                if outcome.changed {
                    let text = state.borrow().buffer.text();
                    let mapper = on_change.borrow();
                    if let Some(mapper) = mapper.as_ref() {
                        return mapper(&text);
                    }
                }
                None
            });
        }

        // The caret blinks on the control's own timer (xui's per-widget timers),
        // so the host has nothing to forward; the control stops it on drop.
        {
            let state = Rc::clone(&state);
            let ui = ui.clone();
            let id = control.id();
            let _ = control.set_timer(BLINK_MS, move || {
                let mut state = state.borrow_mut();
                // No blink without the keyboard: an editor behind another
                // window would repaint twice a second for a caret nobody sees.
                if state.focused && state.window_active {
                    state.toggle_blink();
                    // Only the caret's line changed.
                    let line = events::caret_rect(&ui, id, &state);
                    drop(state);
                    if let Some(line) = line {
                        ui.invalidate_rect(id, line);
                    }
                }
                None
            });
        }

        Ok(Editor {
            control,
            state,
            on_change,
        })
    }

    /// Replaces the highlighter, re-lexing the whole buffer with it.
    ///
    /// [`Editor::new`] starts with [`PlainText`](crate::PlainText); pass a
    /// language highlighter here to colour the text.
    pub fn with_highlighter(self, highlighter: impl Highlighter + 'static) -> Editor<M> {
        self.set_highlighter(highlighter);
        self
    }

    /// Replaces the clipboard the editor copies, cuts and pastes through.
    ///
    /// [`Editor::new`] uses [`platform::clipboard`](crate::platform::clipboard):
    /// the window's portable clipboard (`Ui::clipboard_text`). An app that
    /// wants another store implements [`Clipboard`](crate::Clipboard) and
    /// passes it here.
    pub fn with_clipboard(self, clipboard: impl Clipboard + 'static) -> Editor<M> {
        self.set_clipboard(clipboard);
        self
    }

    /// Replaces the clipboard on a live editor, like
    /// [`Editor::with_clipboard`] for an editor that is already built.
    pub fn set_clipboard(&self, clipboard: impl Clipboard + 'static) {
        self.state.borrow_mut().clipboard = Box::new(clipboard);
    }

    /// Replaces the highlighter on a live editor, re-lexing the whole buffer.
    pub fn set_highlighter(&self, highlighter: impl Highlighter + 'static) {
        {
            let mut state = self.state.borrow_mut();
            let state = &mut *state;
            state.set_highlighter(Box::new(highlighter));
        }
        self.control.invalidate();
    }

    /// Maps a text change to the app's message. The closure returns `Some(msg)`
    /// to raise it, or `None` to ignore the change; it receives the new text.
    pub fn on_change(self, mapper: impl Fn(&str) -> Option<M> + 'static) -> Editor<M> {
        *self.on_change.borrow_mut() = Some(Box::new(mapper));
        self
    }

    /// The widget's node identity.
    pub fn id(&self) -> WidgetId {
        self.control.id()
    }

    /// Gives the editor the keyboard focus.
    pub fn focus(&self) {
        self.control.focus();
    }

    /// Tells the editor whether its window has the keyboard. The caret of an
    /// inactive window is hidden and its blink stops; a host that never calls
    /// this gets a caret that blinks whenever the widget has the focus.
    pub fn set_window_active(&self, active: bool) {
        let mut state = self.state.borrow_mut();
        if state.window_active != active {
            state.window_active = active;
            state.reset_blink();
            drop(state);
            self.control.ui().invalidate(self.control.id());
        }
    }

    /// Lets the painter skip the lines a paint will not keep: `source`
    /// answers, during a paint, with the rectangle being repainted in the
    /// canvas's coordinates (`None` for all of it). Without one every paint
    /// draws every visible line.
    pub fn set_paint_damage(&self, source: impl Fn() -> Option<Rect> + 'static) {
        self.state.borrow_mut().paint_damage = Some(Box::new(source));
    }

    /// Marks the widget selected, so its painter draws a form-editor outline.
    pub fn set_selected(&self, selected: bool) {
        self.state.borrow_mut().selected = selected;
        self.control.set_selected(selected);
    }

    /// Re-clamps the scroll so the caret stays visible after the node's bounds
    /// changed. A mounted layout calls this from its `placed` hook on a window
    /// resize; the widget's own event mapper also handles a node-level
    /// `Resize`, so either path keeps the caret and scroll valid.
    pub fn on_resize(&self) {
        let ui = self.control.ui();
        let id = self.control.id();
        let mut state = self.state.borrow_mut();
        crate::events::ensure_visible(&mut state, ui, id);
    }

    /// The first visible line and display column, for a host that checks the
    /// scroll after a re-flow.
    pub fn scroll_position(&self) -> (usize, usize) {
        let state = self.state.borrow();
        (state.view.first_line, state.view.first_col)
    }
}
