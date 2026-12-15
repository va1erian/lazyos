//! The desktop surface: the wallpaper and an `IconView` of the desktop
//! folder's icons ([`super::deskicons`], [`super::deskdir`]), and the shell's
//! heartbeat.
//!
//! The desktop is the primary xui window, so its timer drives everything that
//! is not a pointer event on a panel: the shell subscription's events, the
//! `os.lazy.shell` requests, the clock, the theme and the desktop folder.

use crate::trace::{self, Channel};
use std::cell::RefCell;
use std::rc::Rc;

use lazyshell::desktop::grid::Grid;
use lazyshell::taskbar::BAR_H;
use lazyshell::Rect as ShellRect;
use xui_core::app::{App, Ui};
use xui_core::arrange::{absolute, build, icon_view_with, Handle, LayoutExt, Mounted};
use xui_core::backend::PlatformSpec;
use xui_core::image::Image;
use xui_core::widget::{IconSize, IconView};
use xui_core::{Dip, Rect};

use super::ctx::Ctx;
use super::deskicons::{self, DragSource, Icons};
use super::icons::IconCache;
use super::taskbar::{self, BarApp};
use super::theme::desktop_theme;
use super::wallpaper::Wallpaper;
use super::{heartbeat, link, menu, notify, service, wake};
use crate::client_window::SurfaceRole;

/// Inset of the icon columns from the screen's top-left corner.
const ICONS_INSET: i32 = 12;
/// A medium icon tile's size and the gap between tiles (xui's metrics), and
/// the slack a column keeps beside its tile.
const TILE_W: i32 = 190;
const TILE_H: i32 = 50;
const TILE_GAP: i32 = 4;
const COLUMN_SLACK: i32 = 20;
/// Side of the launch-origin square around the pointer.
const LAUNCH_TILE: i32 = 48;

/// A desktop message.
pub enum DeskMsg {
    Tick,
    /// Activate the icon in view slot `index` (double-click).
    Launch(usize),
    /// The icon selection changed.
    Selection,
    /// The scan worker finished a look at the desktop folder
    /// ([`super::deskdir::Scanner`]).
    Scanned(Box<super::deskscan::Outcome>),
    /// The wallpaper worker finished loading a picture.
    Wallpaper(Box<super::wallpaper::Loaded>),
    /// The worker that copied or moved dropped files finished.
    Dropped(Box<xui_explorer::std_platform::DropReport>),
}

/// The desktop window's app.
pub struct DesktopApp {
    ctx: Rc<Ctx>,
    icons: Rc<IconView<DeskMsg>>,
    /// The layout that places the icon view at its columns.
    placement: Mounted<DeskMsg>,
    beat: heartbeat::Heartbeat,
    /// How often the heartbeat runs, and what wakes it in between.
    pace: wake::Pace,
    service: service::ShellService,
    /// The package icons decoded so far.
    images: IconCache,
    wallpaper: Wallpaper,
    /// The icon columns in screen pixels: where the labels sit.
    labels: ShellRect,
    /// Whether the icons sit on something dark (the picture, else the background colour).
    dark: bool,
    /// How the view's slots map to icons.
    grid: Grid,
    /// What a drag out of the desktop carries.
    drag: Rc<RefCell<DragSource>>,
}

/// The desktop window's spec: the whole screen (in design pixels, like
/// every shell size; the backend draws it at the UI scale).
pub fn spec(ctx: &Ctx) -> PlatformSpec {
    let (w, h) = ctx.screen;
    PlatformSpec::new("LazyShell desktop").size(Dip(w as f32), Dip(h as f32))
}

impl DesktopApp {
    /// Build the desktop, then the taskbar panel; take the work area and
    /// start the heartbeat. Called once the shell subscription is held.
    pub fn build(ctx: Rc<Ctx>, windows: usize, ui: &mut Ui<DeskMsg>) -> DesktopApp {
        let dark = ctx.theme.borrow().background_is_dark();
        ui.set_theme(desktop_theme(&ctx.theme.borrow().palette(), dark));
        let grid = Grid::new(ctx.icons.borrow().len(), rows_fit(&ctx));
        let area = icons_area(&ctx, grid);
        let model = Icons {
            items: ctx.icons.borrow().clone(),
            images: Vec::new(),
            grid,
        };
        let handle = Handle::new();
        let (x, y, w, h) = icons_design(&ctx, grid);
        let placement = ui
            .mount(
                absolute().child(
                    icon_view_with(model)
                        .then(|view| {
                            view.on_activate(|index| Some(DeskMsg::Launch(index)))
                                .on_selection(|_| Some(DeskMsg::Selection))
                        })
                        .bind(&handle)
                        .at(x, y, w, h),
                ),
            )
            .expect("desktop icons");
        let icons = handle.get();
        icons.set_icon_size(IconSize::Medium);
        icons.select(None);
        let drag = Rc::new(RefCell::new(DragSource {
            view: Some(icons.id()),
            paths: Vec::new(),
        }));
        deskicons::wire_drag(&ctx, ui.window(), Rc::clone(&drag));

        open_bar(&ctx, ui);
        let (w, h) = ctx.screen;
        let work = ctx.to_screen(ShellRect::new(0, 0, w, h - BAR_H));
        if let Err(code) = ctx.client.set_work_area(work.x, work.y, work.w, work.h) {
            ctx.note("workarea", || format!("SHELL:WORKAREA:FAIL err={}", -code));
        }
        ctx.bar_changed();
        if windows > 0 {
            trace::line!(Channel::Shell, "RESTART:PASS windows={windows}");
        }
        // From here the folder is scanned off this thread (the first load,
        // above, ran inline so the first frame has its icons).
        ctx.start_scanner(ui.proxy());
        ctx.reload_desktop(true);
        ui.on_timer(|_| Some(DeskMsg::Tick));
        let mut app = DesktopApp {
            ctx,
            icons,
            placement,
            beat: heartbeat::Heartbeat::new(),
            pace: wake::Pace::start(ui),
            service: service::ShellService::default(),
            images: IconCache::default(),
            wallpaper: Wallpaper::default(),
            labels: ShellRect::new(area.left, area.top, area.width(), area.height()),
            dark,
            grid,
            drag,
        };
        // The first frame shows the inline first load's pictures.
        let images = app.icon_images();
        app.icons.set_model(Icons {
            items: app.ctx.icons.borrow().clone(),
            images,
            grid,
        });
        app
    }

    /// Activate the icon in slot `index`, zooming a launched window open
    /// from the tile the pointer double-clicked (the desktop is at the
    /// screen origin, so window pixels are screen pixels, in design pixels
    /// here).
    fn launch(&self, index: usize) {
        let (x, y) = self.ctx.backend.pointer();
        let (x, y) = self.ctx.to_design(x, y);
        let (w, h) = self.ctx.screen;
        let origin = (x >= 0 && y >= 0 && x < w && y < h).then(|| {
            ShellRect::new(
                x - LAUNCH_TILE / 2,
                y - LAUNCH_TILE / 2,
                LAUNCH_TILE,
                LAUNCH_TILE,
            )
        });
        deskicons::activate(&self.ctx, index, self.grid, origin);
    }

    /// The selection changed: what a drag would now carry.
    fn selection_changed(&self) {
        let icons = self.ctx.icons.borrow();
        let paths = self
            .icons
            .selection()
            .into_iter()
            .filter_map(|slot| self.grid.item_at(slot))
            .filter_map(|index| icons.get(index))
            .filter_map(|item| self.ctx.icon_path(item))
            .collect();
        self.drag.borrow_mut().paths = paths;
    }

    /// One heartbeat: events, requests, clock, theme, desktop folder.
    fn tick(&mut self, ui: &Ui<DeskMsg>) {
        // Each chore is timed (`UI:STALL kind=chore`): the heartbeat runs them
        // all on the one thread that draws the taskbar and the desktop.
        use crate::stall::chore;
        if self.ctx.bar.borrow().is_none() && self.beat.retry_bar() {
            chore("open_bar", || {
                open_bar(&self.ctx, ui);
                self.ctx.bar_changed();
            });
        }
        chore("link::pump", || link::pump(&self.ctx, ui));
        // `init` gave up on an app of this session: tell the user (#549).
        let failures = chore("failures::poll", || self.ctx.failures.borrow_mut().poll());
        for failure in failures {
            notify::post_failure(&self.ctx, failure);
        }
        chore("notify::pump", || notify::pump(&self.ctx, ui));
        chore("service::pump", || {
            self.service.pump(&self.ctx, ui, &mut self.beat)
        });
        chore("tray::pump", || super::tray::pump(&self.ctx, ui));
        if chore("beat::clock", || self.beat.clock(&self.ctx)) {
            chore("repaint_bar(clock)", || self.ctx.repaint_bar());
        }
        if chore("beat::theme", || self.beat.theme(&self.ctx)) {
            chore("retheme", || self.retheme(ui));
            chore("rebuild_icons(theme)", || self.rebuild_icons(ui));
            // A new clock format (Settings, Time & Date) changes the width
            // the clock reserves, so the entries move.
            if self.ctx.bar.borrow().is_some() && taskbar::measure_clock(&self.ctx, ui) {
                self.ctx.bar_changed();
            }
            self.ctx.repaint_bar();
            self.ctx.repaint_menu();
        }
        let apps_due = self.beat.launchers_due();
        if apps_due || self.beat.folder_due() {
            chore(
                if apps_due {
                    "reload_desktop(apps)"
                } else {
                    "reload_desktop"
                },
                || self.ctx.reload_desktop(apps_due),
            );
        }
        if self.ctx.icons_changed.replace(false) {
            chore("rebuild_icons", || self.rebuild_icons(ui));
        }
        self.beat.report_first_frame(&self.ctx, self.icons.len());
        self.settle_pace(ui);
    }

    /// Choose the next beat: the endpoints this one read wake the loop
    /// themselves, so the timer is fast only while something moves by the
    /// clock.
    fn settle_pace(&mut self, ui: &Ui<DeskMsg>) {
        let ctx = &self.ctx;
        let handles = [
            Some(ctx.events),
            self.service.endpoint(),
            notify::endpoint(ctx),
            super::tray::endpoint(ctx),
        ];
        // A clock that shows seconds must not be a quarter second late.
        let seconds = ctx.theme.borrow().clock_format().seconds;
        let lively = seconds || notify::lively(ctx) || super::tray::lively(ctx);
        self.pace.settle(ui, &ctx.backend, &handles, lively);
    }

    /// Apply the settings just read: the picture (loaded when its path
    /// changed), then the colours, with label ink that reads on the picture.
    fn retheme(&mut self, ui: &Ui<DeskMsg>) {
        let s = self.ctx.scale();
        let screen = (self.ctx.screen.0 * s, self.ctx.screen.1 * s);
        let path = self.ctx.theme.borrow().wallpaper().to_owned();
        let (request, cleared) = self.wallpaper.sync(&path, screen, self.labels);
        if cleared {
            self.ctx.backend.set_backdrop(ui.window(), None);
        }
        if let Some(request) = request {
            start_wallpaper(request, ui);
        }
        self.apply_theme(ui);
    }

    /// A worker's picture: paint it and re-ink the labels for it, then start
    /// the newer one that waited for this worker.
    fn wallpaper_loaded(&mut self, loaded: super::wallpaper::Loaded, ui: &Ui<DeskMsg>) {
        let (changed, next) = self.wallpaper.finish(loaded);
        if let Some(request) = next {
            start_wallpaper(request, ui);
        }
        if changed {
            self.ctx
                .backend
                .set_backdrop(ui.window(), self.wallpaper.image());
            let was_dark = self.dark;
            self.apply_theme(ui);
            // The icons were built for the old ink (`retheme` ran before
            // this answer): pick their light or dark set again.
            if self.dark != was_dark {
                self.rebuild_icons(ui);
            }
        }
    }

    /// The colours, with label ink that reads on the picture.
    fn apply_theme(&mut self, ui: &Ui<DeskMsg>) {
        let feed = self.ctx.theme.borrow();
        self.dark = self
            .wallpaper
            .dark()
            .unwrap_or_else(|| feed.background_is_dark());
        ui.set_theme(desktop_theme(&feed.palette(), self.dark));
    }

    /// Rebuild the view from the icons: re-lay the columns when their count
    /// changed, then hand the view the new model.
    fn rebuild_icons(&mut self, ui: &Ui<DeskMsg>) {
        let images = self.icon_images();
        let grid = Grid::new(self.ctx.icons.borrow().len(), rows_fit(&self.ctx));
        if grid.columns != self.grid.columns {
            let area = icons_area(&self.ctx, grid);
            // Re-place the same view at the new columns: a fresh layout
            // around it, not a hand move a later relayout would undo.
            let view = Rc::clone(&self.icons);
            let (x, y, w, h) = icons_design(&self.ctx, grid);
            self.placement = ui
                .mount(absolute().child(build(move |_| Ok(view)).at(x, y, w, h)))
                .expect("desktop icons");
            self.labels = ShellRect::new(area.left, area.top, area.width(), area.height());
        }
        self.grid = grid;
        self.icons.set_model(Icons {
            items: self.ctx.icons.borrow().clone(),
            images,
            grid,
        });
        self.icons.select(None);
        self.drag.borrow_mut().paths.clear();
    }
}

impl DesktopApp {
    /// Each icon's picture: its package's, else the themed icon of what it
    /// is, from the theme that reads on the desktop (`breeze-dark` on a dark
    /// picture).
    fn icon_images(&mut self) -> Vec<Option<Rc<Image>>> {
        let scale = self.ctx.scale();
        let packages = self.ctx.icon_images.borrow();
        let items = self.ctx.icons.borrow();
        items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let package = packages.get(index).map(String::as_str).unwrap_or("");
                self.images.get_scaled(package, scale).or_else(|| {
                    let names = deskicons::themed_names(item);
                    let scale = scale.max(1) as u32;
                    self.ctx.themed.named(&names, DESK_ICON, scale, self.dark)
                })
            })
            .collect()
    }
}

/// The side of a desktop icon, in design pixels (the view's `Medium` tiles).
const DESK_ICON: u32 = 32;

/// How many icons one column holds on this screen.
fn rows_fit(ctx: &Ctx) -> usize {
    let height = ctx.screen.1 - BAR_H - ICONS_INSET * 2;
    usize::try_from((height + TILE_GAP) / (TILE_H + TILE_GAP)).unwrap_or(1)
}

/// The icon view's rectangle in design pixels for `grid`, as `(x, y, width,
/// height)`: as many columns as it has, anchored to the top-left corner.
fn icons_design(ctx: &Ctx, grid: Grid) -> (i32, i32, i32, i32) {
    let columns = i32::try_from(grid.columns).unwrap_or(1);
    let width = columns * (TILE_W + TILE_GAP) - TILE_GAP + COLUMN_SLACK;
    let bottom = ctx.screen.1 - BAR_H - ICONS_INSET;
    let right = (ICONS_INSET + width).min(ctx.screen.0);
    (
        ICONS_INSET,
        ICONS_INSET,
        right - ICONS_INSET,
        bottom - ICONS_INSET,
    )
}

/// The same rectangle in screen pixels: where the labels sit.
fn icons_area(ctx: &Ctx, grid: Grid) -> Rect {
    let (x, y, w, h) = icons_design(ctx, grid);
    let s = ctx.scale();
    Rect::new(x * s, y * s, (x + w) * s, (y + h) * s)
}

impl App for DesktopApp {
    type Msg = DeskMsg;

    fn update(&mut self, msg: DeskMsg, ui: &mut Ui<DeskMsg>) {
        match msg {
            DeskMsg::Tick => self.tick(ui),
            DeskMsg::Launch(index) => {
                menu::close(&self.ctx);
                self.launch(index);
            }
            DeskMsg::Selection => self.selection_changed(),
            DeskMsg::Dropped(report) => self.ctx.drop_done(*report),
            DeskMsg::Wallpaper(loaded) => self.wallpaper_loaded(*loaded, ui),
            DeskMsg::Scanned(outcome) => {
                self.ctx.scan_done(*outcome);
                if self.ctx.icons_changed.replace(false) {
                    self.rebuild_icons(ui);
                }
            }
        }
    }
}

/// Decode a wallpaper on a worker: reading and decoding a picture is far too
/// long for the UI thread, and the old picture (or the plain colour) stays
/// until the answer. A worker that cannot run answers with the failure.
fn start_wallpaper(request: super::wallpaper::Request, ui: &Ui<DeskMsg>) {
    let stamp = request.stamp();
    xui_work::spawn(
        &ui.proxy(),
        "wallpaper",
        move || request.run(),
        move |answer| {
            let loaded = answer.unwrap_or_else(|failed| {
                super::wallpaper::Loaded::failed(stamp, failed.to_string())
            });
            DeskMsg::Wallpaper(Box::new(loaded))
        },
    );
}

/// Create the taskbar panel at the bottom of the screen. A failure (an older
/// compositor without panels) is logged once and retried by the heartbeat.
fn open_bar<M: 'static>(ctx: &Rc<Ctx>, ui: &Ui<M>) {
    let (w, _) = ctx.screen;
    ctx.backend.set_next_role(SurfaceRole::Panel {
        x: 0,
        y: ctx.bar_y() * ctx.scale(),
    });
    let spec = PlatformSpec::new("LazyShell taskbar").size(Dip(w as f32), Dip(BAR_H as f32));
    let built = Rc::clone(ctx);
    match ui.open_window(spec, move |ui| BarApp::build(built, ui)) {
        Ok(handle) => {
            *ctx.bar.borrow_mut() = Some(handle);
            super::probe::start_button(ctx);
        }
        Err(error) => ctx.note("bar-open", || format!("SHELL:TASKBAR:FAIL {error}")),
    }
}
