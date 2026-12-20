# xui apps: Editor, Paint and Files

The Editor, Paint and Files apps come from the portable crates
`xui-app/crates/code-editor`, `paint` and `explorer` (library crates copied
from `va1erian/xui` and kept in the standalone `xui-app` workspace, so they
build for musl and test on the host). The bins are `xui-app/src/bin/editor.rs`,
`paint.rs` and `files.rs`; the LazyOS seams (`Platform`, `Launcher`, `Storage`,
the clipboard client) live in `xui-app/src/platform/`. Each app is a core
package under `xui-app/packages/` (see [`packages.md`](packages.md)); a new
app starts from `tools/xui/new_app.py` (AGENTS.md, "Project conventions").

What is still worth knowing:

* **xui pin.** `xui-core` and `xui-canvas` are git dependencies on
  `va1erian/xui` at one pinned rev (`xui-canvas` with `default-features =
  false`, so the windowed `winit`/GL backend never enters the musl graph).
  The font, alignment and `Surface::pixels` additions LazyOS needs live
  upstream. Bump procedure and `check_pin.py`: [`xui-plan.md`](xui-plan.md).
* **Keys.** `xui-app/src/backend/input.rs` masks the key with `0x00FF_FFFF`,
  reads the modifier bits (Shift 24, Ctrl 25, Alt 26, Super 27) and does not
  emit a `Char` for a Ctrl/Alt chord. The code table is in
  [`architecture/display.md`](architecture/display.md), "Key codes clients
  receive". Tab and Shift+Tab move widget focus; PageUp/PageDown go to the
  focused widget.
* **Launch arguments.** `init`'s `Launch(app, args, session)` takes an
  absolute path as ONE `argv` item; the app sees `<ELF> --client <path>
  attempt=<n>`. `platform/argv.rs` validates it (absolute, NUL-free, bounded)
  and skips flags and `attempt=`.
* **Open with.** Files calls `mimed.Open`, which resolves the MIME type and
  launches the registered app (`image/png` opens in Paint, `text/plain` in the
  Editor); an unknown type returns `Unsupported`, shown in the status bar.
* **Title.** `os.lazy.display.v1` `SetTitle` (method 29) is owner-only;
  `xuid` bounds and sanitizes the title.
* **Endpoint cache.** `platform/messenger.rs` caches a resolved service
  handle per name for the process lifetime and evicts it only when a call
  finds the peer gone. Closing a resolved endpoint would be peer death for the
  service.
* **Safe saves.** Saves write a temp file and rename it; writes refuse a
  symlink target; Files never follows a link on delete or metadata.
* **Icons.** Files shows the desktop's freedesktop icon theme
  (`Explorer::set_file_icons`, [`icon-themes.md`](icon-themes.md)).

Evidence: `tools/screenshot/examples/xui_editor.json`, `xui_paint.json` and
`xui_files.json` (markers `EDITOR:UP/SAVE/OPEN`, `PAINT:UP/SAVE`,
`FILES:UP/OPEN`), run by `.github/workflows/xui.yml`.
