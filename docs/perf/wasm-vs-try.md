# The WebAssembly desktop against the `/try/` bundle (WA5)

Stage WA5 of the [architecture abstraction plan](../arch-abstraction-plan.md)
measures the native WebAssembly port, the kernel and its programs compiled
to WebAssembly and run in a page (stages WA1 to WA4, WA3b), against what
`/try/` serves today: QEMU compiled to WebAssembly, booting the x86-64
desktop image (PRs #1064 and #1065). The goal is to decide what `/try/`
should serve.

## The answer

| | Native page (this branch) | `/try/` (QEMU on WebAssembly) |
|---|---|---|
| Bundle, compressed (what a visitor downloads) | **10.3 MB** brotli, 12.7 MB gzip | **105.1 MB** (the published `.tar.gz`; 86 MiB disk + 14 MiB emulator, gzip) |
| Page opened to the login screen | **1.05 to 1.12 s** Chrome, 1.19 to 1.48 s Firefox | no login screen (autologin) |
| Page opened to the desktop | **about 1.3 s** + typing (login click to desktop 158 to 332 ms) | 16.0 to 19.0 s (autologin, a provisioned disk) [r] |
| An app from its click to its first frame | **111 to 459 ms** (five core apps, both browsers) | 6 to 27 s (Settings 15 s, Paint 8 s, Editor 12 to 13 s, System Monitor 14 to 45 s) [r] |
| Dragging a window (400 moves at 62.5 a second) | every move drawn: 311 to 314 compositor repaints in a 5 s period; input to next canvas draw p50 9.6 ms (Chrome) and 6.2 ms (Firefox), worst 17.5 ms | not measured; the idle desktop draws 0.4 frames a second and a pointer move reaches the guest's framebuffer in about 27 ms [r] |
| Browser memory, desktop up | 613 to 643 MiB Chrome, 841 to 860 MiB Firefox (private resident, every process) | not measured at the desktop alone |
| Browser memory, apps open | **860 to 924 MiB** Chrome with five apps, 1,314 to 1,330 MiB Firefox | **3,289 to 3,533 MiB** Chrome private memory with Settings and System Monitor [r] |
| What runs | the session, LazyShell and five core apps (Calculator, Docs, Paint, Picture Viewer, Settings) | the whole x86-64 desktop: every core app, Terminal and BusyBox, the system services |
| Browsers checked | Chrome 159, Firefox 163 | Chrome only |

[r]: recorded, not re-measured: the numbers come from the bundle's own
records (below, "The `/try/` numbers"). Fetching the 105 MB bundle needed
an approval this run did not get, so its column comes from earlier
records. The re-measure step is under "Next steps".

**Decision: `/try/` serves both, with the native page as the default**,
once the native page meets the publishing conditions in "Next steps".
The QEMU bundle stays one link away as "the full desktop". The native page
is ten times smaller to download and reaches its login screen in about a
second, where `/try/` needs 16 to 19 s to reach its desktop. Its apps start
30 to 100 times sooner, and it keeps up with a window drag move for move.
With five apps open it uses about a quarter of the memory `/try/` uses with
two. What it cannot do is the reason the QEMU bundle stays: it runs five
apps, not the desktop. There is no Terminal or shell (no fork, no pty), no
Files, Editor, System Monitor or web browser, and no network. The services
a desktop's tray uses are missing too: clock zone, clipboard and elevation.
A visitor who wants those clicks through to the QEMU bundle.

## What was measured, and how

`python tools/wasm/perf.py` (stage WA5) runs the browser harness's own
script (`tools/wasm/browser.py`, judged in full by `browser_judge.py`, so
every measured run is also a passing gate run), adding the measures where
the judge does not look:

- **Times** are the driver's: when a console line was first seen, from the
  page's opening, or from the start of the click that waited for it, as in
  WA3b ("What WA3b changed" in [portability.md](../architecture/portability.md)).
  "Opened" is the navigation. The page and its files come from 127.0.0.1
  with `Cache-Control: no-store`, so the times leave out any download.
- **The drag**: once the five apps are up and the last judged shot is
  taken, the harness presses the left button on Settings' title bar, found
  by its `UI:RECT name=title:Settings` line. It then moves the pointer 400
  times, 16 ms apart (6.4 s), along a path that goes back and forth so every
  move moves the window, and releases (`host/drag.mjs`, over CDP and
  WebDriver BiDi). The page keeps when each canvas draw ended, what it cost,
  and the time from an input sent to the end of the next draw
  (`web/perf.mjs`). That next draw is not always the one the input caused, so
  it is a bound, not a latency. The compositor's own line, `XUID:COMPOSE`
  (one per 5 s period, `user/src/bin/xuid/meter.rs`), is taken from the
  period that holds only drag repaints. Every run checks that the window's
  last `UI:RECT` is where the pointer left it.
- **Memory** is what the operating system counts for every process of the
  browser the harness started (`host/memory.mjs`). That is its first process,
  what descends from it, and whatever names its profile. For each process the
  harness reads its private resident bytes (the pages only it holds, in RAM)
  and its private committed bytes, from Windows' performance counters.
  It samples at the login screen, the desktop, with the five apps up, and
  after the drag. The page's Worker count comes from the runner
  (`workers.mjs`'s `onCounts`). The kernel's 1 GiB shared memory is
  committed only as it is touched, so read the resident figure.
- **The bundle** is what a host serves: the kernel module, the boot volume
  (an MBR disk image holding the programs and the packages) and the page with
  every module it loads, compressed at gzip level 9 and brotli quality 11.
  The kernel is built in the dev profile (`opt-level = 2`, as the x86 image
  ships). Its DWARF line tables and name section make up 80% of its bytes.
  A host would serve it without them, and a run of the stripped kernel
  (`perf.py --stripped`) passes the same gate in both browsers (Chrome: login
  screen 1,119 ms, apps 129 to 400 ms; Firefox: 1,084 ms, 117 to 407 ms).

Five runs per browser on the build of this branch, one browser at a time,
the host otherwise idle (`perf.py` waits for 8 GB free and no QEMU or other
headless browser before each run). The ranges are the lowest to the highest
of the five; all ten runs passed the judge.

```bash
python tools/wasm/browser.py                         # build (and one gate run)
python tools/wasm/perf.py --no-build --runs 5        # Chrome, then Firefox
python tools/wasm/perf.py --no-build --runs 1 --stripped --name stripped
```

Host: Intel Core Ultra 7 270K Plus (24 threads), 31.4 GB RAM, Windows 11
Pro; Chrome 159.0.8154.59 and Firefox 163.0, both headless. The user's own
desktop Firefox (21 processes, not the harness's) was open throughout and
counts in neither figure.

## The native page in detail

### Bundle

| Part | Raw | gzip -9 | brotli -q 11 |
|---|---:|---:|---:|
| `kernel.wasm` as built (with DWARF) | 25,562,851 | 6,022,710 | 4,358,119 |
| `kernel.wasm` without custom sections | 4,945,324 | 775,356 | 564,870 |
| `volume.img` (boot volume) | 56,623,104 | 11,886,640 | 9,720,506 |
| The page and the modules it loads (14 files) | 71,206 | 23,194 | 20,413 |
| **Total, stripped kernel** | **61,639,634** | **12,685,190** | **10,305,789** |

The volume's 56.6 MB is mostly empty ext2 room. What it carries:

- 15 native programs, 5.7 MB: `init`, the WA2 services, `xuid`,
  `inputd`, `pkgd`, `mimed`, `logind` and the boot's two WASI fixtures.
- The login screen and LazyShell, 6.0 MB (2.7 and 3.3 MB).
- The five core packages' archives, 8.0 MB: Calculator 1.1, Docs 1.4,
  Paint 1.6, Picture Viewer 2.7 (`lrplay` with its pictures) and
  Settings 1.2.

The app modules inside them are 2.7 MB (Calculator), 3.6 MB (Docs),
4.0 MB (Paint), 6.2 MB (`lrplay`) and 3.1 MB (Settings), each built
release, `opt-level = "z"`, fat LTO, stripped.

### Times

| | Chrome 159 | Firefox 163 |
|---|---|---|
| Page opened to the login screen (`GREETER:UP:PASS`) | 1,054 to 1,123 ms | 1,188 to 1,475 ms |
| Log in clicked to the login accepted | 41 to 219 ms | 46 to 62 ms |
| Log in clicked to the desktop (`SHELL:UP:PASS`) | 158 to 332 ms | 153 to 170 ms |
| Menu row to `UP`: Calculator | 121 to 129 ms | 111 to 122 ms |
| Docs | 175 to 196 ms | 170 to 183 ms |
| Paint | 224 to 237 ms | 198 to 217 ms |
| Picture Viewer (`lrplay`) | 418 to 459 ms | 374 to 420 ms |
| Settings | 339 to 387 ms | 362 to 388 ms |

These agree with WA3b's single runs (portability.md). One Chrome run took
219 ms to accept the login; the other four took 41 to 52.

### Dragging a window

Settings (its content 660 by 560 pixels) dragged over the other four apps and the
wallpaper, 400 moves 16 ms apart:

| | Chrome 159 | Firefox 163 |
|---|---|---|
| Compositor repaints in the 5 s period of drag | 312 to 314 | 311 to 312 (one run's period fell outside the drag) |
| Pixels per repaint | 378 thousand | 378 thousand |
| Compose, per repaint (`xuid`, in its Worker) | 1.70 to 1.79 ms | 1.60 to 1.67 ms |
| Present, per repaint (the kernel's copy to the framebuffer) | 0.65 to 0.96 ms | 0.65 to 0.76 ms |
| Canvas draws during the drag | 462 to 488 (72 to 76 a second) | 765 to 788 (119 to 123 a second) |
| Time between canvas draws, p50 / p95 / max | 12.5 / 29.1 to 30.6 / 36.1 to 42.4 ms | 4.9 to 5.3 / 17.4 to 22.5 / 33.4 to 33.9 ms |
| A draw's cost (copy and `putImageData`), p50 / p95 / max | 1.5 / 1.9 / 2.3 to 2.8 ms | 0.6 to 0.8 / 1.1 to 1.2 / 2.0 to 2.3 ms |
| Input sent to the end of the next draw, p50 / p95 / max | 9.4 to 9.8 / 10.3 to 10.6 / 12.3 to 17.5 ms | 6.2 to 6.4 / 9.3 to 9.6 / 11.5 to 13.0 ms |

How to read it:

- **The guest kept up.** A move every 16 ms is 312.5 moves in a 5 s
  period, and the compositor repainted 311 to 314 times, once a move. Each
  repaint cost about 2.5 ms of the 16 ms budget (compose plus present).
- **Draws per second are a headless artefact.** Headless browsers do not
  pace animation frames to a display, so the canvas draws whenever damage
  is pending: 72 to 123 draws a second, several per repaint. In a visible
  tab the draws are capped at the display's rate.
- **The worst gaps are the driver's.** The driver's moves were up to 17 ms
  late (CDP and BiDi round trips), and the 29 to 42 ms gaps between draws in
  Chrome follow late moves. They do not follow costly repaints: the worst
  repaint of a period took 6.0 to 7.0 ms.
- The canvas equalled the framebuffer at every judged shot. A later run
  of each browser added a shot after the drag (`dragged.png`), and the
  canvas equalled the framebuffer there too. That shot shows Settings
  moved from (208, 152) to (101, 212), with the pointer on its title bar.

### Memory

| Browser memory (private resident, every process) | Chrome 159 | Firefox 163 |
|---|---|---|
| The login screen | 578 to 592 MiB (11 processes) | 940 to 1,022 MiB (12) |
| The desktop | 613 to 643 MiB | 841 to 860 MiB |
| Five apps up | 860 to 924 MiB (largest process 698 to 766) | 1,314 to 1,330 MiB (largest 941 to 951) |
| After the drag | 934 to 955 MiB | 1,270 to 1,397 MiB |
| Committed, five apps up | 2,015 to 2,075 MiB | 2,593 to 2,610 MiB |
| The page's Workers, five apps up | 24 alive (79 threads started) | 24 alive |

Each app's own memory at its first frame (its `WASM:MEM` line, the same in
both browsers) is Calculator 3.9 MiB, Docs 17.1, Paint 14.5,
Picture Viewer 60.0 and Settings 11.9: 107 MiB in all. LazyShell uses
21.5 MiB and the login screen 4.2. Opening the five apps took Chrome's
resident memory from about 627 to 919 MiB (medians), 292 MiB in all. That
is 107 MiB of memories plus about 37 MiB per app for its Worker, its compiled
module and its buffer copies. In Firefox the same step took about 461 MiB,
about 71 MiB per app beyond its memory.

The risk table's open number was "a Worker per thread costs about 12 MB on
Node, and the page's figure is unknown". It is now known: the desktop with
five apps runs 24 Workers in under 1 GB of Chrome and 1.33 GB of Firefox.
Firefox's login-screen figure is above its desktop figure in every run, so
it collects garbage after the login.

## The `/try/` numbers

None of these were taken in this run. Measuring `/try/` here needs its
published bundle (`lazyos-web-try-dd7d547b866d.tar.gz`, 105,144,984 bytes,
in the `web-try` release, the asset `pages.yml` pins). Only builds older than
that bundle are on this host. The download needs an approval this run did
not get. The numbers come from these records:

- **Size**: the asset's size, read from the release listing on
  2026-12-19 (a measurement). PR #1064 described what is in it: the emulator
  is 41 MiB of WebAssembly built with `-g` (14 MiB compressed), and the disk
  is 256 MiB raw (86 to 87 MiB compressed), both shipped pre-compressed and
  decompressed by the bundle's service worker.
- **Times**: from page load to `PKGD:PROVISION:DONE` (the desktop ready,
  with automatic login) on a provisioned disk. It took 16.6 s on 2026-12-03
  (Chromium, localhost, single run), 17 s on 2026-12-05 (the container) and
  16.0 and 19.0 s on 2026-12-15 (headless Chrome, a test copy of the
  bundle). App starts on 2026-12-05 (patched emulator): Paint 8 s,
  Settings 15 s, System Monitor 14 s. On 2026-12-15: Editor 12.4 and 13.4 s,
  System Monitor 44.7 and 22.6 s, and "6 to 27 s" across apps.
  These are double-clicks on desktop icons, not Start-menu rows, and
  include a different app set.
- **Pointer**: a motion written into the emulator's ring reached the
  guest's framebuffer in a median 27 ms (9 to 36, twelve runs,
  2026-12-03); "about 30 ms" on 2026-12-05. The idle desktop draws 0.4
  frames a second, and it keeps about half the emulated CPU busy.
  No drag was measured.
- **Memory**: Chrome's private memory for the tab was 3,289 MiB with Settings
  open and 3,533 MiB after System Monitor (PR #1065). The emulator reserves a
  fixed 2,300 MB heap, and its worst case at the JIT's 50,000-block cap is
  about 4.2 GB.

## What the native page lacks

From the "Left" lists of [portability.md](../architecture/portability.md)
(WA3b, WA4b2, WA4c):

- **No Terminal or shell.** WASI has neither fork nor a pty, and the
  Linux personality on this target runs WASI modules only, so BusyBox (an
  x86-64 Linux program) cannot run. The console login is out too.
- **Five apps.** Files, Editor, System Monitor, the browsers (`webd` and
  WebKit), the games and every third-party program are not built for the
  target. An app cannot spawn a process. LazyShell's desktop icons for
  Files, Terminal and Editor lead nowhere.
- **No network.** No NIC, no `netd` on the page.
- **Missing desktop services.** `timed`, `elevd`, `healthd`, `clipboardd`
  and `sysmond` are not on the volume (`init` gives each up after five
  tries), so there is no elevation prompt, no clipboard and no clock zone.
- **Nothing persists.** The volume is in memory, so a reload boots fresh.
  Logging out, a second login and first-boot setup are not driven in the page.
- **Not tested**: Safari, a mobile browser, a visible (not headless) tab's
  frame pacing, a slow network.

`/try/` has none of these gaps. It runs the real x86-64 image, and its
weak points are time and memory.

## Decision

Serve both: **the native page at `/try/` by default**, with a link to the
QEMU bundle as "the full desktop (slower; Terminal and every app)".

- A first visit costs 10 MB against 105 MB, and the login screen is up in
  about a second against a 16 to 19 s boot. That is the difference between
  a page people wait for and one they leave.
- The native page starts apps in 0.1 to 0.5 s against 6 to 27 s and keeps up
  with a drag move for move.
- With five apps open it uses 0.9 GB of Chrome, where the QEMU bundle uses
  3.3 to 3.5 GB with two. The QEMU bundle is the one at risk on an 8 GB
  machine.
- The QEMU bundle stays because the native page is a demo of five apps,
  not of LazyOS. The Terminal, the shell, the other apps and the network
  are what a curious visitor tries next. Removing it would take those away.
  It should be offered, not removed.

The default rests on the native page's own runs and on recorded `/try/`
numbers whose milestones differ (an automatic login, other apps, other
dates). The gap is one to two orders of magnitude on every measure, so
re-measuring `/try/` is unlikely to change the decision. It is still the
first next step.

## Next steps

Nothing on the live site changed in this stage. Before the native page can
be the default:

1. **Re-measure `/try/` with this harness**: fetch the pinned asset (with
   approval), serve it on localhost, and run the same drag and memory
   samples on it (`host/memory.mjs` works for any page; the drag needs the
   QEMU page's pointer events).
2. **A publish build**: the stripped kernel (`perf.py --stripped` passes),
   and every program built with trimmed paths
   (`CARGO_UNSTABLE_TRIM_PATHS=true`, `CARGO_PROFILE_*_TRIM_PATHS=all`).
   Panic strings otherwise carry local build paths, and `/try/`'s disk had
   to be scanned for them. A release-profile kernel is worth a try for
   size.
3. **Headers on Pages**: GitHub Pages sends no COOP/COEP, and the page needs
   `SharedArrayBuffer`, so it must carry a service worker like the QEMU
   bundle's `coi-sw.js`. That worker could also decompress pre-compressed files.
4. **`pages.yml`**: publish the native bundle from CI. It can be built from
   this repository, unlike the QEMU bundle, which is built outside it. Move the
   QEMU bundle to `/try/full/`, add the link, and keep its pinned digest.
5. **Safari**, and a visible-tab run of the drag (frame pacing to the
   display), before switching the default.
6. Close the gaps that matter most to a visitor, in order: the missing
   desktop services on the volume (clipboard, clock), Files, and
   persistence of the volume (OPFS or IndexedDB) across reloads.
