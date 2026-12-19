# LazyRAD on LazyOS (run the IDE, produce LazyOS apps)

Two deliverables, both built:

1. **Produce:** a LazyRAD project (forms + Rhai) is packaged as a *LazyOS app*
   that appears in the Start menu, launches through `init`/`mimed` like Editor or
   Paint, and runs sandboxed as an `xuid` client.
2. **Run:** the LazyRAD IDE itself (designer, editor, run/debug) runs as a LazyOS
   desktop app, so a user can build apps on LazyOS without a host machine.

[LazyRAD](https://github.com/va1erian/lazyrad) is a VB6-style RAD IDE in Rust on xui
+ Rhai. This document is the LazyOS half; the LazyRAD half is its platform seam
(`lazyrad_runtime::platform`). User-facing docs are in [`lazyrad/`](lazyrad/index.md).

> Status: P0 to P4 are done. The IDE and the player are the core package
> `os.lazy.lazyrad` (`xui-app/packages/lazyrad`, `LAZYOS_LAZYRAD=1` images):
> `pkgd` installs `bin/lazyrad.elf` and `bin/lrplay.elf` into `/apps` at boot,
> the player is found beside the IDE, and the IDE's data is in
> `$HOME/.apps/os.lazy.lazyrad`. Make LazyOS App hands the package to the
> Installer (section 5); [`lazyrad-package-plan.md`](lazyrad-package-plan.md)
> has the package and the development label. Open work is in section 6.

---

## 1. Why this is mostly packaging, not porting

LazyOS already has the hard parts:

| LazyRAD needs | LazyOS provides | Source |
|---|---|---|
| static `x86_64-unknown-linux-musl` `std` binaries | Linux ABI shim: mmap/brk, threads + futex, `fork`/`execve`/pipes, signals, `/proc/self/mounts` | `linux-abi-plan.md`, `architecture/processes.md` |
| xui on the tiny-skia painter, no winit | `xui-app` `LazyOSBackend` (owner mode and `xuid` client mode), upstream `xui-canvas` with `default-features = false`, bundled fonts | `xui-plan.md` |
| Rhai | `libs/rhai-lazy` + `rhai-host`, Rhai pinned `=1.26.1`, `sync` off | `rhai-plan.md` |
| file dialogs | portable xui file dialog | `xui-apps-integration.md` |
| clipboard | `clipboardd` client in `xui-app/src/platform/clipboard.rs` | same |
| window title, resize, maximize | `os.lazy.display.v1` `SetTitle`, resizable/maximizable windows | `window-resize-plan.md` |
| launching apps | `init` app registry + `os.lazy.init.Launch`, `mimed` open-with | `shell-plan.md` |
| child processes with pipes (debugger) | `fork`/`execve`/`pipe2` | `xui-plan.md` desktop session |
| persistent storage | the user's home (`$HOME`) on the ext2 OS volume or the home volume | `filesystem-plan.md` |

Facts that shape the design:

- **App registry.** `init`'s compile-time table (`user/src/bin/init/apps.rs`
  `APPS`) holds only the built-ins; every desktop app, LazyRAD-made ones
  included, is a package `pkgd` installed and `init` reads from confd's
  `sys/apps/*`.
- **Sandbox profiles.** There is no kernel profile compiled from a manifest for
  the files a user app touches (`files` permissions are consent-only); the
  player enforces its own file allowlist (D5).
- **One xui rev.** `lazyrad-os`'s `[patch]` and `xui-app` pin the same xui
  revision and LazyRAD's own workspace pins it too; bump them together (the
  procedure is in `xui-plan.md`) and `cargo tree` must show no
  `winit|softbuffer|glutin|glow|arboard|xui-gpu`. One Rhai (`=1.26.1`) in both
  repos; with `default-features = false` only a build-time proc-macro pulls
  `getrandom`.
- **Only the home is the user's.** Everything LazyRAD writes lives under
  `$HOME` (`init` passes it to every session app); `/transient` is a ramfs and
  `/apps` belongs to `pkgd`.

---

## 2. Key decisions

| # | Decision | Choice | Why |
|---|---|---|---|
| D1 | What a produced app *is* | A standard **LazyOS `.lzp` package** ([`packages.md`](packages.md), `libs/lazypkg`): `manifest.toml` (`abi = "linux"`), `bin/lrplay.elf` (the player, a copy of the stub), `icons/app-{16,32,128}.png`, and the project under `resources/project/**`. `entry.args = ["--project", "resources/project"]` | LazyRAD does not invent a format; the installer, registry and Start menu treat a LazyRAD app like any other package. The player copy is deflated and bounded by the format's per-entry and total caps. |
| D2 | Player size / sharing | The player ships **inside each package** (the format requires a `bin/*.elf`). One shared player needs a package-dependency concept that does not exist | Keeps packages inside the format. Size is controlled by an `opt-level = "z"`, fat-LTO, stripped player without `metadata`/`internals`. |
| D3 | Where LazyOS-specific code lives | In the **LazyOS repo**, as the standalone workspace `lazyrad-os/` (like `xui-app`, `rhai-host`) with two bins that depend on LazyRAD crates by git `rev` and on `xui-app` (lib) for the backend | LazyRAD stays platform-neutral; LazyOS keeps ownership of init/registry/IDL. |
| D4 | IDE <-> player debug transport | LazyRAD's JSON-lines protocol over **pipes** | No protocol change; section 4 explains the polling launcher LazyOS needs. |
| D5 | Script file access for produced apps | **Sandboxed by default**: read/write only under `$HOME/.apps/<id>/` (never inside `/apps`) plus paths the user picks through the file dialog | Deliberate departure from LazyRAD's desktop default. LazyOS is default-deny with manifest permissions (`security-model.md` sections 4-6); an unbounded Rhai `file` module would defeat it. |
| D6 | App identity | `manifest.toml` `[app].system_name` (reverse-DNS, `user.<author>.<project>`), name, version, declared `[permissions]`; `pkgd` owns registration | Matches the manifest-driven model; permissions are shown at install and update. |

---

## 3. What was built

- **P0, the platform seam** (LazyRAD side, `lazyos-p0` branch history):
  desktop-only crates (`rfd`, `directories`, `dark-light`, winit) are gated
  behind features; `lazyrad_runtime::platform` abstracts dialogs, config dir,
  clipboard, `spawn_player` and `fs_policy`; the player's entry point takes a
  backend factory; the `fs-sandbox` feature (root dir + allowlist) backs the
  `file`/`dir`/`path` stdlib modules and is on for the LazyOS player.
- **P1, the player** (`lazyrad-os/src/bin/lrplay.rs`): `lrplay --project <dir>`
  connects as an `xuid` client, registers fonts, runs the form, sets the
  window title from `form.title` and closes on `WINDOW_CLOSE`. `msg_box` stays
  LazyRAD's non-blocking in-window `Dialog` + callback. Evidence:
  `LRPLAY:UP|EVENT|EXIT`; session `lazyrad_hello.json`.
- **P2, packages** (`lazyrad-packager` in the LazyRAD repo): a zip writer and
  `build_package(project, options)` that lays out the `.lzp` of D1 (manifest from
  the `.lrp`, the player stub, icons, project). Permissions are derived from
  what the project uses: `files = ["read:$HOME/.apps/<id>", "write:$HOME/.apps/<id>"]`,
  `os.lazy.clipboard.v1` only if the `clipboard` module is used, interfaces and
  topics from the `msg`/`sys::*` calls ([`lazyrad-messenger-plan.md`](lazyrad-messenger-plan.md)).
  Tests re-open every package with `lazypkg::Package::open`.
- **P3, the IDE** (`lazyrad-os/src/bin/lazyrad.rs`): a single-window `xuid`
  client reusing `xui-app/src/platform/`: the portable file dialog (start
  directory `$HOME/projects`, then `$HOME`, then `/transient`), the
  `clipboardd` client, the desktop theme, embedded fonts. Settings live in
  `$HOME/.apps/os.lazy.lazyrad/config/`. Play spawns the player with pipes
  (section 4).
- **P4, Make LazyOS App** (section 5).
- **Hardening:** the player runs under Rhai's operation, memory and call-depth
  limits; a player crash is an `init` supervision event.
- **P6 stretch, partly done:** the player installs `msg` and the generated
  `sys::*` modules ([`rhai/msg.md`](rhai/msg.md)) and the `modplay` module
  ([`lazyrad-modplay.md`](lazyrad-modplay.md)); see also
  [`lazyrad-pictures.md`](lazyrad-pictures.md).

Sizes (release, `opt-level = "z"`, fat LTO): `lrplay.elf` about 5.3 MiB (2.1 MiB
deflated in a package), `lazyrad.elf` about 7.3 MiB; the package archive is about
5.5 MiB, under `pkgd`'s 8 MiB limit.

### Findings that still bind the code

- **`current_exe()` is wrong on LazyOS.** The kernel hard-codes `/proc/self/exe`
  to `/busybox` (`kernel/src/process/linux/pathops.rs`). `lrplay` and the IDE
  find their install directory from `argv[0]`, and a relative `--project` (and
  the default `resources/project`) resolves against it. `init` starts an
  installed app with its absolute path as `argv[0]`
  (`/apps/<system_name>/<version>-<digest8>/bin/lrplay.elf`).
- **A process spawned by a `xuid` client can open its own window** when started
  with `--client`; without it the player tries to bind the display as owner.
  The IDE launcher passes `--client`.
- **A bin ELF may be a Linux-ABI xui client**, and the manifest must say
  `abi = "linux"` so `init` picks the Linux personality. The app runs as the
  launching session's user under the label `app:<system_name>`
  (`PKGD:LAUNCH:LABEL`) and survives a reboot (`PKGD:RECONCILE:PASS`).
- **`/tmp` is a 4 MiB ramfs**, too small for a player copy (`cp` fails with
  ENOSPC); session scripts build app trees under the home.
- **Tab and Shift+Tab indent in the code editor** (`NodeSpec::wants_tab`; both
  input paths of the backend deliver it); `lazyrad_tab.json` checks it.

---

## 4. Debugger and the launcher

LazyOS does not share a descriptor table between threads, so LazyRAD's portable
launcher (reader and exit-watcher threads) loses the pipe and the wait status.
`lazyrad-os::launcher::PollingLauncher` polls non-blocking pipes on the window
timer instead; no Messenger transport was needed. The debugger (LazyRAD's
breakpoints, steps, Locals, Call Stack, Immediate) rides the same seam:

- **IDE to player.** `PollingLauncher` (an unlabelled IDE) and `DevLauncher` (the
  packaged IDE, whose Play is a development run, see
  [`lazyrad-package-plan.md`](lazyrad-package-plan.md)) start the player with
  `--client --debug <project>` and a piped, non-blocking stdin. `src/input.rs`
  queues the bytes: a full pipe (`EAGAIN`) keeps the line and every poll tries
  again, a partial write keeps its tail, `EPIPE` closes the queue (later lines
  fail with `SendError::Closed`), and the queue is bounded (`SendError::Full`).
- **Player to IDE.** Events arrive on stdout through the same polled pipe and
  are decoded by `lazyrad_ide::run::stdout_event` (one JSON object per line,
  `"v":1`); anything else stays program output.
- **The player's stdin.** `lrplay --debug` installs `src/debugio.rs`: stdin in
  non-blocking mode, read from the main thread. The debug callback polls it
  every 128 script nodes, so Break and breakpoints set while it runs reach a
  loop that never returns; a stopped program waits in a poll-and-sleep loop. End
  of input resumes the program with the debugger off, so a dead IDE never leaves
  a player stuck.
- **Evidence.** `LRPLAY:DEBUG:PASS`, `LRIDE:BREAK|STEP|PAUSE|STOPERR:PASS:...` and
  `LRIDE:LOCALS:PASS:<n>`; `tools/screenshot/examples/lazyrad_debug.json`
  drives them. Not exercised on LazyOS: the F8 / Shift+F8 keys, the Immediate
  tab, break on error, and an IDE that dies while the program is stopped.
- **Limit.** The player's window freezes while stopped, and it holds the
  keyboard focus right after it opens, so click the IDE before using its
  keyboard shortcuts.

---

## 5. Make LazyOS App

File -> **Make LazyOS App...** (shown only when the platform gives the IDE an
installer): save, compile check, build the `.lzp` with the same player the IDE
runs programs with, then the handoff. The IDE is a labelled core package and
`pkgd` refuses labelled callers, so it never calls `pkgd`
(`lazyrad-os/src/handoff`):

1. pre-check the package in the IDE's own process (`pkgstore::inspect`, the
   function `pkgd`'s `Inspect` runs);
2. stage it as `/transient/lazyrad-<system_name>-<version>.lzp` (about 2 MiB
   deflated, within `Inspect`'s 8 MiB cap);
3. `mimed.Open(path, "install")`: `init` starts the Installer unlabelled, it
   shows the consent screen and calls `pkgd.Install`;
4. follow `system/events/pkg/install|denied` by `system_name` and digest (the
   broker wraps the payload in `central`'s parcel; read it with
   `rhai_lazy::msg::topics::unwrap`);
5. start the app with `init.Launch`.

Only `midlc`-generated stubs are used. The wait blocks the IDE's window until
the Installer finishes; cancelling in the Installer publishes no event, so a
cancel is reported after five minutes. Sessions (data disk required:
`python -m tools.mkdisk target/lr-data.img`): `lazyrad_makeapp.json`
(`LRIDE:PKG:REVIEW|INSTALL|LAUNCH:PASS`, `PKGD:INSTALL:PASS`,
`PKGD:LAUNCH:LABEL`, `LRPLAY:UP:PASS`) and `lazyrad_makeapp_reboot.json`
(`PKGD:RECONCILE:PASS n=1`, the menu entry, launch).

---

## 6. Open work and risks

- **Manage Apps** (list and remove what the IDE produced) is not built.
- **Shared player** across packages needs a package-dependency concept (D2).
- **Multi-window forms** (`form.show()`) need `xuid` clients that own several
  surfaces; secondary forms are in-window dialogs.
- **Not yet in the stdlib:** `notify`, plain PCM playback (`audio.beep`) and
  `http.get` ([`networking-plan.md`](networking-plan.md)).
- **IDE responsiveness** is low on the software present path with a large
  window; typing into a 2000-line, 150 KB module updates the document in about
  20 to 270 ms per key (`lazyrad_typing.json`), so session scripts pace steps
  2-3 s apart.
- Property-grid scrolling did not repaint rows in one probe; not investigated.
- **Permission enforcement** is the player's own allowlist plus consent, until a
  kernel profile enforces manifest `files` rules.
- The Installer blocks the IDE's UI thread while it waits (section 5).
- Intermittently the data volume is unusable at boot (`confd: /data/confd not
  usable: probe write failed (errno 22)`, then `PKGD:STORE:ABSENT`); retrying
  the boot works. Not investigated (kernel/ext2 side).

Conventions: every Messenger interface is a `.midl` under `idl/`; kernel and
service changes ship correctness and stress tests; graphics claims are verified
with screenshots that are read (`.github/workflows/xui.yml` runs the sessions);
source files stay under 500 lines.
