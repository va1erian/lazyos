//! The calls that talk to the compositor about this app's windows (client
//! mode): size hints and size requests, surface roles and ids, the desktop
//! theme, and tearing the surfaces down. In owner mode they do nothing.

use super::{LazyOSBackend, Mode, WindowIcon};
use crate::client_window::SurfaceRole;
use crate::display;

impl LazyOSBackend {
    /// Make this app's windows resizable within the given content bounds
    /// (`min_w`/`min_h` at least, `max_w`/`max_h` at most; a `max` of 0 means
    /// the screen), in design pixels: they are multiplied by the UI scale.
    /// Windows already open take them at once, so an app may call it while it
    /// builds its first window (`xui_app::app`'s `run` closure). Apps that never call
    /// it keep the old fixed-size behaviour.
    pub fn set_size_hints(&self, min_w: u32, min_h: u32, max_w: u32, max_h: u32) {
        self.size_hints.set(Some((min_w, min_h, max_w, max_h)));
        for window in self.windows.borrow().values() {
            if let (true, Some(client)) = (window.resizable, &window.client) {
                self.send_size_hints(client.surface);
            }
        }
    }

    /// Ask the compositor to keep this app's windows when the window manager
    /// closes them (the X button, Alt+F4): the app still gets its close event
    /// and decides, destroying the window (quitting) when it agrees. For an app
    /// that must ask first, such as a terminal with a program running. Windows
    /// already open take it at once; an older compositor ignores it.
    pub fn ask_before_close(&self) {
        self.ask_close.set(true);
        for window in self.windows.borrow().values() {
            if let (true, Some(client)) = (window.resizable, &window.client) {
                self.send_close_mode(client.surface);
            }
        }
    }

    /// Show `rgba` (`side` x `side`, straight alpha) as every window's icon:
    /// its title bar and taskbar entry. Windows already open take it at once;
    /// an older compositor ignores it.
    pub fn set_window_icon(&self, side: u32, rgba: Vec<u8>) {
        *self.window_icon.borrow_mut() = WindowIcon::Ready(side, rgba);
        for window in self.windows.borrow().values() {
            if let (true, Some(client)) = (window.resizable, &window.client) {
                self.send_icon(client.surface);
            }
        }
    }

    /// Find the window icon with `find` when the first window opens, so an
    /// app with only chromeless surfaces (the shell) never reads one.
    pub(crate) fn want_window_icon(&self, find: impl FnOnce() -> Option<(u32, Vec<u8>)> + 'static) {
        *self.window_icon.borrow_mut() = WindowIcon::Wanted(Box::new(find));
    }

    /// Send the app's window icon, if any, for `surface` (client mode).
    pub(crate) fn send_icon(&self, surface: u64) {
        let Mode::Client(state) = &self.mode else {
            return;
        };
        let mut icon = self.window_icon.borrow_mut();
        if let WindowIcon::Wanted(_) = &*icon {
            let WindowIcon::Wanted(find) = std::mem::replace(&mut *icon, WindowIcon::None) else {
                return;
            };
            if let Some((side, rgba)) = find() {
                *icon = WindowIcon::Ready(side, rgba);
            }
        }
        if let WindowIcon::Ready(side, rgba) = &*icon {
            let _ = state.borrow().client.set_icon(surface, *side, rgba);
        }
    }

    pub(crate) fn send_close_mode(&self, surface: u64) {
        if let (true, Mode::Client(state)) = (self.ask_close.get(), &self.mode) {
            let _ = state.borrow().client.set_close_mode(surface, true);
        }
    }

    /// Sends the app's size hints, if any, for the compositor surface
    /// `surface` (client mode).
    pub(crate) fn send_size_hints(&self, surface: u64) {
        let (Some((min_w, min_h, max_w, max_h)), Mode::Client(state)) =
            (self.size_hints.get(), &self.mode)
        else {
            return;
        };
        // Design pixels to screen pixels; a `max` of 0 stays "the screen".
        let scale = self.scale();
        let _ = state.borrow().client.set_size_hints(
            surface,
            min_w * scale,
            min_h * scale,
            max_w * scale,
            max_h * scale,
        );
    }

    /// Make the *next* window this app opens a `role` surface (the shell's
    /// desktop and panels); later windows are ordinary windows again. A
    /// desktop or panel has no chrome, no size hints and no keyboard session,
    /// and a panel is placed at its `(x, y)` before its first frame.
    pub fn set_next_role(&self, role: SurfaceRole) {
        self.next_role.set(role);
    }

    /// The compositor connection, in client mode, for the protocol calls the
    /// toolkit has no words for (the shell's taskbar and work-area calls).
    pub fn display_client(&self) -> Option<display::Client> {
        match &self.mode {
            Mode::Client(state) => Some(state.borrow().client),
            Mode::Owner { .. } => None,
        }
    }

    /// The compositor surface id behind `window`, in client mode.
    pub fn surface_of(&self, window: xui_core::backend::WindowId) -> Option<u64> {
        let windows = self.windows.borrow();
        Some(windows.get(&window.raw())?.client.as_ref()?.surface)
    }

    /// Whether compositor surface `surface` is one of this app's windows.
    pub fn owns_surface(&self, surface: u64) -> bool {
        self.windows
            .borrow()
            .values()
            .any(|window| window.client.as_ref().is_some_and(|c| c.surface == surface))
    }

    /// The pointer's last position in window pixels, as the most recent
    /// pointer event reported it.
    pub fn pointer(&self) -> (i32, i32) {
        self.pointer.get()
    }

    /// Ask the compositor to resize this app's window to `width` x `height`
    /// content design pixels (a compact/expanded toggle; multiplied by the UI
    /// scale like the size hints). The compositor clamps it to
    /// the size hints and answers with a `Configure`, which reaches the app as
    /// `Event::Resize`; a failure (no hints, old compositor, owner mode) is
    /// ignored because the window then simply keeps its size.
    pub fn request_size(&self, width: u32, height: u32) {
        let Mode::Client(state) = &self.mode else {
            return;
        };
        let client = state.borrow().client;
        let (width, height) = (width * self.scale(), height * self.scale());
        for window in self.windows.borrow().values() {
            if let Some(surface) = &window.client {
                let _ = client.request_size(surface.surface, width, height);
            }
        }
    }

    /// The desktop's widget theme (`GetTheme` mode and accent) as an xui
    /// [`Theme`](xui_core::Theme); `None` in owner mode (no compositor) or
    /// when the compositor does not answer, and the app keeps xui's default.
    pub fn desktop_theme(&self) -> Option<xui_core::Theme> {
        let Mode::Client(state) = &self.mode else {
            return None;
        };
        let client = state.borrow().client;
        let reply = client.get_theme().ok()?;
        // A compositor that predates the fields sends neither: keep the default.
        let mode = uitheme::Mode::parse(&reply.mode)?;
        Some(xui_settings::theme_ops::xui_theme(mode, reply.accent))
    }

    /// Whether the desktop is in its dark mode (the light one when the
    /// compositor does not say), for themed icons (`crate::menuicon`).
    pub fn desktop_is_dark(&self) -> bool {
        let Mode::Client(state) = &self.mode else {
            return false;
        };
        let client = state.borrow().client;
        client
            .get_theme()
            .ok()
            .and_then(|reply| uitheme::Mode::parse(&reply.mode))
            == Some(uitheme::Mode::Dark)
    }

    /// Destroy every client-mode surface and its event channel, if any.
    pub(crate) fn destroy_surface(&self) {
        if let Mode::Client(state) = &self.mode {
            let client = state.borrow().client;
            for window in self.windows.borrow().values() {
                if let Some(surface) = &window.client {
                    surface.close(client);
                }
            }
        }
    }
}
