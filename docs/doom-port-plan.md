# Plan: Doom (doomgeneric) + Freedoom on LazyOS

> **Status: D0 to D4 are implemented; D5 is partly done; D6 is open.** Doom
> ships as the `.lzp` package `org.lazy.doom` (`games/doom/`, `tools/doom/`,
> [`games/doom/README.md`](../games/doom/README.md)) with the Freedoom IWAD
> inside it, installed through `pkgd`.

**Goal:** a windowed Doom in the LazyOS desktop, launched like any installed
app, running the **Freedoom** IWAD (freely redistributable), built as an
ordinary `x86_64-unknown-linux-musl` static binary and run on the Linux ABI
personality. No kernel changes are the target; every kernel gap hit becomes a
fixture or kernel test first, not a Doom-side workaround.

**Non-goals (v1):** sound and music (see D6), networked multiplayer, mouse
look, fullscreen scanout.

## Decisions

| Question | Choice | Why |
|---|---|---|
| Engine | [`doomgeneric`](https://github.com/ozkl/doomgeneric) (GPL-2.0, from id's linuxdoom), fetched at a pinned revision (`tools/doom/fetch.py`), never committed | The platform layer is 6 functions (`DG_Init`, `DG_DrawFrame`, `DG_SleepMs`, `DG_GetTicksMs`, `DG_GetKey`, `DG_SetWindowTitle`) and a `DG_ScreenBuffer` of 32-bit XRGB. No SDL, no sockets, no sound required. |
| Game data | Freedoom `freedoom1.wad` (BSD-3-Clause), fetched with a pinned SHA-256 and cached under `target/doom/`; never committed | Redistributable, so it can ship in the package. |
| Language split | C engine compiled by `zig cc` (`tools/xui/zig.py`, the toolchain the Docs app uses; no Docker), linked into a small Rust binary that implements the `DG_*` hooks | The display client is Rust and goes through the generated Messenger code; the Rust `main` owns the loop and calls `doomgeneric_Create`/`doomgeneric_Tick`. |
| Licence | The engine is GPL-2.0-or-later, so it combines with the GPL-3.0-or-later wrapper; `games/doom/NOTICE` carries the source offer | The engine is statically linked into a shipped ELF. |
| Packaging | A user package (`.lzp`), not a core one and not image-embedded. `LAZYOS_DOOM=1` (`run_demo.py --doom`, the launcher's Doom switch) only places it at `/system/share/samples/doom.lzp` (`build_support/doom_embed.rs`); a user installs a copy through `pkgctl` or the Installer, and `init` lists it with the installed apps in the `games` menu category | The OS volume keeps installed apps across boots; no `init` registry row. |
| WAD placement | Inside the package (`resources/freedoom1.wad`) | `lazypkg` caps are 256 MiB per entry and 1 GiB total, and `pkgd` streams a package with the native ranged read (`read_at`, syscall 30), so the 28 MiB IWAD never sits in the kernel heap. Once installed the WAD lives on the ext2 OS volume, read through the VFS. |
| Display client | `games/doom/` links `xui-app` as a library (`xui_app::client_window`: buffer slots, `Present`, the `inputd` session) | A separate raw-surface client crate was deferred; both would sit on the same protocol. |

## Architecture

```
xuid (compositor)
   ^  os.lazy.display.v1 over Messenger (client mode)
   |
doom.elf  (static musl, Linux ABI personality)
   |- Rust: main(), DG_* hooks, window and input on xui_app::client_window
   `- C:    doomgeneric engine, built by zig cc
        fopen/fread/fseek on freedoom1.wad -> openat/read/lseek/fstat
```

Per frame: `doomgeneric_Tick()` renders into `DG_ScreenBuffer` (640x400 XRGB),
`DG_DrawFrame` copies it into the attached shared surface buffer and commits
the damage. `DG_GetKey` drains a queue filled from the event endpoint. The
game finds its IWAD from `argv[0]` (`<install>/resources/freedoom1.wad`);
config and saves go to `$HOME/.apps/org.lazy.doom` (the one write the
manifest asks for), and only with no `HOME` to `/tmp/doom`.

| Piece | Where |
|---|---|
| Platform hooks `DG_*` | `games/doom/src/hooks.rs` |
| Window, frames, keys | `window.rs`, `window_input.rs` |
| Headless mode (`-frames N -timedemo demo1`) | `headless.rs` |
| Pure logic, host-tested | `keymap.rs`, `keys.rs`, `pixels.rs`, `launch.rs`, `crc.rs` |

## Input

Both input paths are implemented: the `inputd` session (physical HID key
codes, so Ctrl fires, Shift runs, Alt strafes; focus loss releases every key)
and the legacy `KeyDown`/`KeyUp` path (`F` fires, `R` runs, since modifier
keys are not forwarded as events there). Held-key repeat is ignored by
tracking each key's down state. Compositor-reserved chords (Alt+Tab, Alt+F4)
never reach the game. Mouse look needs a pointer-capture feature in `xuid`
(a separate proposal with its own IDL change); the game is keyboard-only.

## Phases

| Phase | What | State |
|---|---|---|
| D0 | Toolchain spike: pinned engine and Freedoom, build flags, a host smoke test | done |
| D1 | Headless boot on the ABI personality: load the WAD, run frames, hash the framebuffer | done (`doom.elf -frames 200 -timedemo demo1` prints `DOOM:HEADLESS:PASS frames=200 crc=<hex>`) |
| D2 | Windowed video, 640x400, title "Freedoom" | done |
| D3 | Input (above) | done |
| D4 | Packaging and launch (`tools/doom/build.py`, the package, the image switch) | done |
| D5 | CI and regression coverage | partly: `tools/screenshot/examples/doom.json` installs the package, runs the headless timedemo checksum, launches the game from the start menu and plays (`.github/workflows/doom.yml`). Open: the ABI-matrix row, a full-length timedemo soak and a repeated start/exit soak (fd and page leaks) |
| D6 | Stretch, each independent | open |

D6 items: sound and music ([`game-sound-plan.md`](game-sound-plan.md): effects
through `audiod`, then OPL music from `GENMIDI`); mouse capture in `xuid`;
scaling and vsync-aligned commits; Freedoom Phase 2 and other IWADs through a
file picker; savegames on a data volume.

## Risks

| Risk | Mitigation |
|---|---|
| 28 MB WAD reads are slow | The ext2 OS volume and larger read buffers; measure startup. |
| Frame pacing: Doom expects 35 Hz and busy-waits | `DG_SleepMs` is `nanosleep`; measure with `tools/bench/`. |
| Keyboard model mismatch (repeat, chords, blur) | Edge-tracking layer and release on blur. |
| Repo size and licence | Fetch at build time with pinned hashes; ship `NOTICE`; never commit WADs. |
