# Icon themes (freedesktop, Breeze)

LazyOS finds pictures for applications, menus and window chrome the way a
freedesktop desktop does: by **icon name** (`document-save`,
`utilities-terminal`, `applications-games`), looked up in an **icon theme**
under the [Icon Theme Specification][spec]. The image ships KDE's
[Breeze][breeze] theme, its dark variant and the `hicolor` fallback. Every
picture of a thing (an app, a file, a folder, a settings page, a menu row)
comes from the theme. The single-colour outlines on toolbars and icon buttons
(and the tray's items) are a separate set, the named Lucide outlines of
[`docs/icons.md`](icons.md); nothing else draws them on LazyOS.

[spec]: https://specifications.freedesktop.org/icon-theme-spec/latest/
[breeze]: https://invent.kde.org/frameworks/breeze-icons

## Where the icons are

| Path | What |
|---|---|
| `/system/share/icons/breeze` | Breeze, light (under `fhs::share::ICONS`, `/system/share/icons`) |
| `/system/share/icons/breeze-dark` | Breeze Dark: the icons whose colours follow the colour scheme, recoloured; `Inherits=breeze,hicolor` |
| `/system/share/icons/hicolor` | The specification's fallback theme (an `index.theme` only) |
| `~/.local/share/icons` | A user's own themes and overrides, searched first (`fhs::share::USER_ICONS_SUBDIR`) |

Each theme is a directory with an `index.theme` and one directory per
context and size (`actions/16`, `actions/16@2x`, `apps/48`, `apps/128`,
...). Desktop images only (`assets/manifest.txt`).

## Looking an icon up

`libs/icontheme` implements the specification's lookup: the chosen theme,
then its `Inherits` parents, then `hicolor`; in each theme a directory
drawn for the exact size and scale wins, else the closest
(`DirectorySizeDistance`); when no theme has the name it is shortened at its
last dash (`document-save-as`, then `document-save`, then `document`). Only
`.png` files are returned: the themes are rendered to PNG at build time and
nothing decodes SVG at run time.

```rust
let mut lookup = icontheme::Lookup::system(std::env::var("HOME").ok().as_deref());
let path = lookup.find("breeze", "document-save", 16, scale);
let first = lookup.find_first("breeze", &["applications-accessories", "applications-utilities"], 16, 1);
```

Keep one `Lookup` per process: it caches the parsed indexes and directory
listings. It accepts untrusted input (a name off the wire, a theme a user
installed): names with `/`, `..` or over 128 bytes are refused, index files
are read with a size cap and bounded lists, and inheritance is walked with a
visited set and a depth cap.

The desktop picks the theme from its mode: `breeze` on a light desktop,
`breeze-dark` on a dark one (`xui-app/src/shell/themed.rs`). Application
icons are full-colour and live only in `breeze`, so both resolve them the
same.

## Where icons show

- **Title bars.** `xuid` draws a window's icon left of its title
  (`os.lazy.display.v1` `SetIcon`, method 50: owner-only, at most 64 pixels
  square, straight-alpha RGBA, resampled once to 16 design pixels).
  `xui_app` sends one for every window: the package's own icon
  (`icons/app-16.png`, `app-32.png` on a HiDPI desktop), or the themed icon
  an app names with `xui_app::app(..).icon("utilities-terminal")`.
- **Taskbar.** The shell reads each window's icon back (`GetIcon`, method
  51, shell-only) when the window opens or its icon changes
  (`SurfaceChanged` kind `Icon`) and draws it in the entry.
- **Start menu.** Every row has an icon: an app row its package icon (a
  built-in program a themed one), a category row
  `applications-<category>`, the session rows `system-log-out`,
  `system-reboot` and `system-shutdown` (`lazyshell::menu::icons`).
- **Package icons.** Every package's `icons/app-{16,32,128}.png` is a Breeze
  icon (`xui-app/crates/app-icons`, `PACKAGES`): the freedesktop name its job
  has (`utilities-terminal`, `system-file-manager`, `application-pdf`), else
  its menu category's (`applications-games`, `applications-other`).
- **Desktop icons.** A desktop icon shows its package icon; an app without
  one (a built-in, or a core app `init` has not placed yet) shows
  `lazyshell::menu::icons::app_names`, a folder `folder`, and a file the icon
  Files gives its type (`xui-app/src/shell/deskicons.rs`).
- **Files.** Tiles and details rows name a generic MIME type icon per kind
  of entry (`folder`, `image-x-generic`, `audio-x-generic`,
  `video-x-generic`, `application-x-archive`, `application-pdf`, `text-html`,
  `text-x-script`, `text-x-generic`; `xui-explorer` `model::icons`). The Files
  bin hands the explorer `menuicon::themed_sizes(name, TILE_ICONS)`, one
  handle per name holding the 16, 32 and 48 design-pixel pictures at the UI
  scale (up to 128 pixels, `winicon::load_picture`), so each tile size draws
  a picture of its own size. A picture's decoded thumbnail still replaces its
  tile's icon.
- **Lists in the portable app crates.** A crate under `xui-app/crates/` that
  `xui-app` depends on cannot call `menuicon` (a cycle); it asks
  `xui_host::icons::themed(name)`, which `xui_app` points at `menuicon` when
  the app starts, and draws its Lucide outline when that answers `None` (a
  headless test). The Archiver's rows (`folder`, `text-x-generic`,
  `emblem-symbolic-link`, `go-up`) and the Settings pages
  (`preferences-desktop-theme`, `preferences-system-time`, ...) do, and so do
  the NES Player's menus, LazyWriter's table menu and LazyWeb's menus
  (`tab-new`, `view-refresh`, `bookmark-new`, ...) and bookmarks menu
  (`text-html`, `folder-bookmark`), through `xui_host::icons::or_outline`.
  A Settings page is a full-colour Breeze picture that ships at its 32-pixel
  tile size; a crate's test checks each name it asks for ships
  (`xui_host::testing::breeze_ships`).
- **Not themed.** Toolbar buttons and other icon buttons keep their Lucide
  outlines, as do the tray's items, a notification's level glyph, and the
  check marks and chevrons menus draw. xui's own file dialog still draws
  Lucide rows (a hook upstream would be needed).

- **Menus and toolbars inside apps.** An app's own File or Edit menu, or a
  toolbar, takes a themed icon wherever it takes a Lucide outline:
  `file.item(SAVE, "&Save").icon(xui_app::menuicon::themed("document-save"))`
  (Editor's menus do). `themed` returns at once with an empty xui
  `BitmapIcon` (`IconRef::Bitmap`), which draws nothing; a worker thread
  looks the name up in the desktop's theme (`breeze`, or `breeze-dark` on a
  dark desktop) at 16 design pixels and the UI scale, decodes the PNG with
  the same caps as window icons, fills the handle and rings the event loop's
  doorbell, and the windows repaint (`LazyOSBackend::repaint_for_icons`,
  which compares xui's `bitmap_revision`). The UI thread reads no file, each
  name is resolved once per UI thread, and a disabled menu entry or toolbar draws its picture
  at half opacity. Each icon logs `MENUICON name=... theme=... side=...
  source=...` on the app's channel, or `MENUICON none name=...` when the
  theme has no such icon (the entry then shows no icon). The desktop's mode
  and scale are read when the app first asks for an icon (an app started
  with `xui_app::app(..).run`); switching either later does not redo icons
  an app already shows.

## Adding an icon

1. Add its freedesktop name to `tools/icons/names.txt`.
2. Vendor it from a breeze-icons checkout at the pinned tag (`v6.9.0`):
   `cargo run --manifest-path tools/icons/breeze/Cargo.toml -- vendor --from <checkout>`.
   This copies every Breeze size of every listed name into
   `vendor/breeze-icons/icons/`, following symlinks (including the text stubs a
   checkout without symlink support leaves).
3. Render: `cargo run --manifest-path tools/icons/breeze/Cargo.toml -- render`.
   Each SVG becomes a PNG at its size, at twice it for sizes up to 32
   (`@2x`), and the largest full-colour one (32 or more, in `apps`,
   `categories`, `devices`, `mimetypes`, `places` or `preferences`) also at
   128, so a package icon is never drawn up; an icon with the
   `current-color-scheme` stylesheet gets a `breeze-dark` copy with `Text`
   turned `#fcfcfc` and `Background` `#2a2e32`, as upstream's
   `generate-symbolic-dark` does. Unchanged files are not rewritten.
4. For a package icon, point its entry in `xui-app/crates/app-icons` at the
   name and run `cargo run --manifest-path xui-app/Cargo.toml -p app-icons`
   (its tests refuse a name the theme lacks or has only below 128 pixels).
   Each crate that names icons has a test that they ship in the tree.

Do not use a KDE application's own brand icon (`kate`, `okular`,
`kolourpaint`, ...) for a LazyOS app: use the generic freedesktop name.

## Licence

Breeze icons are LGPL-3.0-or-later (`vendor/breeze-icons/COPYING-ICONS`,
also installed as `/system/share/icons/breeze/COPYING-ICONS`); see
[`THIRD_PARTY.md`](../THIRD_PARTY.md).
