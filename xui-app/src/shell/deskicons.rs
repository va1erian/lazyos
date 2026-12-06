//! The desktop's icons as an icon-view model, what activating one does, and
//! the desktop's side of drag and drop.
//!
//! The icons sit in left-anchored columns ([`lazyshell::desktop::grid`]):
//! the icon view's slots map to items through the grid, and a slot in a
//! short column's foot is empty. Activating an icon launches a shortcut's
//! app, browses a folder (or a shortcut to one) in Files, or hands a file to
//! `mimed`. An icon of the desktop folder can be dragged out as a
//! `text/uri-list` (onto a Files window, say), and one dropped on the
//! desktop goes into the folder ([`Ctx::drop_on_desktop`]).

use crate::trace::{self, Channel};
use std::cell::RefCell;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use lazyshell::desktop::folder::{Item, Kind};
use lazyshell::desktop::grid::Grid;
use lazyshell::menu::icons::app_names;
use lazyshell::Rect as ShellRect;
use xui_core::backend::{Canvas, WidgetId, WindowId};
use xui_core::icon::IconRef;
use xui_core::image::Image;
use xui_core::widget::IconModel;
use xui_core::{Rect, Theme};
use xui_explorer::model::icon_name;
use xui_explorer::platform::{Kind as FileKind, Launcher};

use super::ctx::Ctx;
use super::deskdir::{open_action, Open};
use crate::backend::{DragOffer, DropEvent};
use crate::platform::launcher::LazyLauncher;
use crate::platform::urilist;

/// The app that browses folders.
const FILES_APP: &str = "os.lazy.files";

/// The icons as an icon model.
pub struct Icons {
    pub items: Vec<Item>,
    /// Each item's picture: its package icon, else its themed icon
    /// ([`themed_names`]).
    pub images: Vec<Option<Rc<Image>>>,
    pub grid: Grid,
}

impl Icons {
    fn at(&self, slot: usize) -> Option<(usize, &Item)> {
        let index = self.grid.item_at(slot)?;
        self.items.get(index).map(|item| (index, item))
    }
}

impl IconModel for Icons {
    fn items(&self) -> usize {
        self.grid.slots()
    }

    fn icon(&self, _item: usize) -> Option<IconRef> {
        None
    }

    fn paint_icon(
        &self,
        slot: usize,
        canvas: &mut dyn Canvas,
        rect: Rect,
        _: &Theme,
        _: u32,
    ) -> bool {
        if let Some(image) = self
            .at(slot)
            .and_then(|(index, _)| self.images.get(index))
            .and_then(Option::as_ref)
        {
            canvas.draw_image(image, rect);
        }
        true
    }

    fn line(&self, slot: usize, line: usize) -> Option<&str> {
        let (_, item) = self.at(slot)?;
        (line == 0).then_some(item.label.as_str())
    }
}

/// The freedesktop icons an item shows when it has no package icon, best
/// first: an app's (a built-in, or a core app `init` has not placed yet), a
/// folder's, or a file's by its extension, as Files shows it.
pub fn themed_names(item: &Item) -> Vec<&'static str> {
    let file = |name: &str| {
        vec![
            icon_name(OsStr::new(name), FileKind::File),
            "text-x-generic",
        ]
    };
    match &item.kind {
        Kind::App(app) => app_names(app).to_vec(),
        Kind::Folder => vec!["folder"],
        Kind::Link(path) if !path.rsplit('/').next().unwrap_or("").contains('.') => {
            vec!["folder"]
        }
        Kind::Link(path) => file(path),
        Kind::File => file(&item.name),
    }
}

/// Activate the icon in view slot `slot`, zooming a launched window from
/// `origin` (design pixels).
pub fn activate(ctx: &Ctx, slot: usize, grid: Grid, origin: Option<ShellRect>) {
    let Some(item) = grid
        .item_at(slot)
        .and_then(|index| ctx.icons.borrow().get(index).cloned())
    else {
        return;
    };
    let path = ctx.icon_path(&item);
    match open_action(&item, path) {
        Some(Open::Launch(app)) => {
            let _ = ctx.launch(&app, origin);
        }
        Some(Open::Browse(dir)) => match dir.to_str() {
            Some(dir) => {
                let _ = ctx.launch_with(FILES_APP, dir, origin);
            }
            None => trace::line!(Channel::Shell, "OPEN:FAIL not UTF-8"),
        },
        Some(Open::File(file)) => match LazyLauncher::new().open(&file) {
            Ok(()) => trace::line!(Channel::Shell, "OPEN:PASS {}", file.display()),
            Err(error) => trace::line!(Channel::Shell, "OPEN:FAIL {}: {error}", file.display()),
        },
        None => {}
    }
}

/// What a drag out of the desktop may carry: the icon view and the paths of
/// the selected icons, kept current by the desktop's `update`.
#[derive(Default)]
pub struct DragSource {
    pub view: Option<WidgetId>,
    pub paths: Vec<PathBuf>,
}

/// Wire the desktop's drag and drop: a press-and-drag on a selected folder
/// icon offers it, and a `text/uri-list` dropped on the desktop window
/// `desktop` goes into the folder. The hooks hold the context weakly (the
/// backend that owns them belongs to it).
pub fn wire_drag(ctx: &Rc<Ctx>, desktop: WindowId, source: Rc<RefCell<DragSource>>) {
    ctx.backend.on_drag_gesture(move |_, widget, _| {
        let source = source.borrow();
        if source.view != Some(widget) || source.paths.is_empty() {
            return None;
        }
        trace::line!(Channel::Shell, "DESKTOP:DRAG:{}", source.paths.len());
        Some(DragOffer {
            mime: urilist::MIME.to_owned(),
            bytes: urilist::encode(&source.paths).into_bytes(),
        })
    });
    let weak: Weak<Ctx> = Rc::downgrade(ctx);
    ctx.backend.on_drag_event(move |window, event| {
        let DropEvent::Drop {
            mime,
            data,
            modifiers,
            ..
        } = event
        else {
            return;
        };
        let Some(ctx) = weak.upgrade() else {
            return;
        };
        if window != desktop || mime != urilist::MIME {
            return;
        }
        match data {
            Ok(bytes) => ctx.drop_on_desktop(&urilist::decode(bytes), *modifiers),
            Err(code) => trace::line!(Channel::Shell, "DESKTOP:DROP:FAIL paste err={code}"),
        }
    });
}
