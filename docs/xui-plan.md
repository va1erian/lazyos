# Plan: run `xui` apps on LazyOS in the tiny-skia (canvas) renderer

**Goal:** run an ordinary `xui` application (`xui-core` + a **tiny-skia software
renderer**) inside a LazyOS window, with real input, **without** `winit`,
`softbuffer`, `glutin`/`glow`, or any OS windowing system.

> **Status:** done. M0 to M2 and the compositor-client milestone landed, and
> desktop apps are built on this foundation (see "Status" below). Upstream
> `xui-canvas` has a default-on `winit-backend` feature, so building it with
> `default-features = false` gives the software painter core LazyOS wants (no
> vendor fork, no `[patch]`).

This builds on `docs/linux-abi-plan.md` (Rust `std` via the Linux x86_64 ABI
shim). `xui` is a `std` library (`Rc`, `Vec`, `format!`, `std::thread`), so
running an xui app presupposes `std` on LazyOS.

## How it works

`xui-canvas` without its window hosts is the **software painter core**:
`SkiaCanvas` (an impl of `xui_core`'s `Canvas` trait over `tiny-skia`), node,
clip and cull compositing, and the `TextShaper` (`cosmic-text`). LazyOS adds
`LazyOSBackend` (`xui-app/src/backend/`), an implementation of
`xui_core::backend::Backend` modelled on xui's `OffscreenBackend` (an
in-memory node table, painters composited into a `Surface`) with a real event
loop. It presents pixels two ways:

- **Owner mode:** native syscall 12 (`bind`/`present`/`input_poll`; the shared
  buffers are Messenger's `buffer_create`,
  [`architecture/display.md`](architecture/display.md)) for a task that owns the
  framebuffer.
- **Client mode:** the `os.lazy.display.v1` client of `xuid`
  (`LazyOSBackend::connect` / `new_client`): create a surface, attach a shared
  buffer, commit damage rectangles per invalidated node, consume pointer, key
  and `WINDOW_CLOSE` events from the event endpoint.

`input_poll` records and display events are translated to `xui` events (mouse
move/down/up, key/char) and routed to the node under the pointer (keys to the
focused node). Unsupported: `native_window` (`None`), `capture`/`run_modal`
(the defaults), GL. Text uses the bundled `DroidSans.ttf` (see below).

## Status (issues #114, #153, #168)

Landed in `xui-app/` (a standalone static-musl workspace built by
`tools/xui/build.py`, embedded as `/system/bin/xapp` with `LAZYOS_XUID=1` +
`LAZYOS_XUI_APP=<path>`):

- **M0:** `src/bin/m0.rs`, a `std` shim over syscall 12 that paints a gradient
  and presents. Prints `XUIAPP:PRESENT:PASS`.
- **M1:** `backend::LazyOSBackend` with a real event loop for a display-owning
  task. The Counter (`src/bin/counter.rs`) paints and presents;
  `XUIAPP:COUNTER:PASS` follows the first frame.
- **M2:** `input_poll` records are translated to `xui` events; a real left
  click increments the Counter and prints `XUIAPP:INPUT:PASS`.
- **Viewers** (issue #153): `src/bin/sysmon.rs` (syscall-14 dashboard:
  frame/slab/heap gauges, uptime, task table; a Services tab, issue #489, lists
  `init`'s supervised services with `healthd`'s health through the generated
  stubs in `src/services.rs`) and `src/bin/fabricmon.rs` (syscall-5 panel:
  registry names with owners/interfaces, topics-broker counts, shared
  buffers/handles, per-task usage; the registry and topics wires come from the
  generated `messenger-generated` stubs, issue #302, while the stats payload is
  a raw syscall snapshot). Both refresh on a one-second backend timer, route
  `r`/`q` through the backend's focused-node keyboard path, print
  `SYSMON:UP:PASS` / `FABMON:UP:PASS` (plus refresh and quit markers, and
  `SYSMON:VIEW:*` / `SYSMON:SERVICES:PASS` for the tabs), and are captured by
  `.github/workflows/xui.yml`.

Text uses the bundled `DroidSans.ttf` (Apache-2.0, see `assets/fonts/README.md`) via `include_bytes!` (the Terminal alone switches to JetBrains Mono for its fixed grid).
`xui-core` and `xui-canvas` are git dependencies on `va1erian/xui`, pinned to
the same `rev = "c8961f988b713ecd832e106bce4d6de7a10a0ac8"` (see
`xui-app/Cargo.toml`). `xui-canvas` is built with `default-features = false`: that
turns off its `winit-backend` feature (winit/softbuffer/glutin/glow/arboard/
windows/xui-gpu) and leaves the pure tiny-skia/cosmic-text software painter
core, including the in-memory font API (`set_default_font`/`add_font`/
`set_default_family`, which build the shaper database from registered bytes
without scanning the system font directories or memory-mapping files, since LazyOS's
Linux ABI has anonymous `mmap` only), per-line horizontal alignment for
natural-width runs, and `Surface::pixels` for a clone-free present. There is no vendored copy and no `[patch]` in `xui-app/`; `emusic/` carries
one, see below.

**Bumping the pinned rev:** `python tools/xui/bump_pin.py <rev|branch>` does all of
this (add `--lazyrad <ref>` for `lazyrad-os`'s LazyRAD pin, `--skip emusic
--skip lazyrad-os` while those are held in `LAGGING`, `--dry-run` to preview);
by hand: both `xui-core` and `xui-canvas` (and the dev-only
`xui-canvas` in the `crates/*` manifests) MUST move to
the same new commit together, or two different `xui_core` versions end up in the
graph. Bump every `rev = "..."` under `xui-app/`, then run `cargo fetch` in
`xui-app/` (or just build) to refresh `Cargo.lock`; confirm the diff touches
only the three xui packages, and re-run
`cargo tree --target x86_64-unknown-linux-musl | grep -E
'winit|softbuffer|glutin|glow|arboard|xui-gpu'` to confirm the windowing crates
are still absent.
`games/doom/`, `games/srb2kart/` and the `games/quake/` manifest template pin the same commit, and
so do `lazyrad-os/` and `emusic/` whenever they are not held in `LAGGING` of
`tools/xui/check_pin.py`. LazyRAD pins the common revision itself (bump it in
va1erian/lazyrad first, then pass `--lazyrad`); emusic's frontend pins an older
one, so `emusic/` carries a `[patch]` pinning every xui package to the common
revision, so `xui-app`'s path dependency and the fetched repository resolve to
one `xui_core`; a plain bump moves it with the rest. A lagging LazyRAD gets the
same kind of `[patch]` in `lazyrad-os/`. A workspace that has to wait is held back with `--skip` and listed in
`LAGGING` (empty now), and its `[patch]` then names the held revision. `python tools/xui/check_pin.py` (run by CI) fails when any manifest or
lockfile disagrees, and lists a workspace that has to wait (`LAGGING`) with the
reason.

**Compositor client (issue #168)** — `src/bin/client.rs` (`xui-client`)
runs the same counter + an `Edit` text field as a `xuid` client:
`LazyOSBackend::new_client` resolves `os.lazy.display.v1` through the raw
syscall-5 shim (wire codecs from the generated `messenger-generated` stubs), creates a surface, attaches a display shared buffer
(Messenger's `buffer_create`), commits damage rectangles per invalidated node, and
consumes pointer/key/`WINDOW_CLOSE` events from its event endpoint. The
compositor chrome (drag, minimize, close) is `xuid`'s, and a title-bar
drag works on the app window. Build with `LAZYOS_XUID=1`, `LAZYOS_XUI_CLIENT=1`
and `LAZYOS_XUI_APP=<xui-client.elf>`; the kernel then spawns `xuid` + the app
and no `xdemo`, so the app is the first surface at the top-left. Owner mode
(`LAZYOS_XUI_APP` without `LAZYOS_XUI_CLIENT`) is unchanged.

**Desktop session (issues #215/#216, `LAZYOS_DESKTOP=1` #217)** — one switch
expands to the whole recipe: a services session, `xuid`, and the xui apps.
Since F5 (issue #509) each desktop app is a core package
(`xui-app/packages/<short>/`, `/system/packages/os.lazy.<short>.lzp`) that
`pkgd` installs into `/apps` at boot; Devices, the Installer and LazyShell
stay built-in `/system/bin` programs. `init` opens the apps whose
manifest sets `autostart` as `xuid` clients once provisioning is done; by
default nothing is autostarted (`LAZYOS_XUI_AUTOSTART` lists the stems to open,
`term` for the Terminal) and the apps open on demand from
LazyShell's start menu (grouped by package category) or desktop icons (each
package's own icon) (issue #157).
`sysmon`/`fabricmon`/`counter` pick client mode via `LazyOSBackend::connect`;
the new `xui-term` hosts BusyBox `sh` on a pseudo-terminal (issue #254). The desktop
image also ships the migrated document apps **Editor**, **Paint** and **Files**
(on demand rather than autostarted): Files opens a
text file in the Editor through `mimed`'s open-with registry. The desktop profile starts no
demo/evidence programs (no `flaky`, `top` launch self-test or clipboard demo
pair). Captured by `tools/screenshot/examples/xui_desktop.json` in the `xui-app`
job.

**Keyboard focus routing (issue #151)** — the backend now tracks focus stops
(the Tab-order nodes plus button-like controls), moves focus on a pointer press
that lands on one, delivers `SetFocus`/`KillFocus`, and routes `KeyDown`,
`KeyUp` and `Char` to the focused node rather than the node under the pointer.
`Tab`/`Shift+Tab` cycle focus; with `xuid` running (client mode) a plain `Tab`
reaches the client (the compositor keeps only Alt+Tab/Ctrl+Tab), and
`PageUp`/`PageDown` are delivered to the focused widget (the Editor scrolls)
instead of cycling focus. The client session
clicks the `Edit`, moves the pointer away and types (`XUIAPP:KEY:PASS`), cycles
to the counter button and activates it with Space (`XUIAPP:COUNTER:1`), then
cycles back and types again.

`tools/screenshot/examples/xui_counter.json` scripts the M2 click;
`tools/screenshot/examples/xui_sysmon.json` and `xui_fabricmon.json` script the
viewers, and `tools/screenshot/examples/xui_client.json` the client-mode
session (focus routing, key-driven counter, drag, minimize/restore, close).
`.github/workflows/xui.yml` builds the app, boots each image headlessly, and
checks the serial markers and pixels.

**Not built:** DPI *changes* (a fixed integer scale from `GetOutput` landed with
[hidpi-plan.md](hidpi-plan.md)), zero-copy scanout, and `std::thread` workers via
`proxy()`. Resize is built (#412: the backend turns `Configure` into a
`Resize` event, [window-resize-plan.md](window-resize-plan.md)), and every
pointer event is surface-relative with the button id on presses and releases
(`idl/display.midl`, issue #287).

**Docs app.** `xui-docs` (`xui-app/docs/`) renders Markdown in a light view of `webd`
(WebKit; it used Blitz until webd's P3), a `xuid` client like the other apps; see [`xui-docs.md`](xui-docs.md). The
mouse wheel now reaches xui apps (see `architecture/display.md`).

**LazyWriter.** `writer` (issue #533) is a word processor on xui's
`xui-rich-text` editor, ported from its `wordpad` example; see
[`xui-writer.md`](xui-writer.md).
