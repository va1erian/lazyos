# The WebAssembly desktop against the `/try/` bundle (WA5)

Stage WA5 of the [architecture abstraction plan](../arch-abstraction-plan.md)
compares two ways of running LazyOS in a browser. The first is the native
WebAssembly port: the kernel and its programs compiled to WebAssembly and
run in a page (stages WA1 to WA4 and WA3b). The second is what `/try/`
serves today: QEMU compiled to WebAssembly, booting the x86-64 desktop
image (PRs #1064 and #1065). The goal is to decide what `/try/` should
serve.

## The answer

| | Native page (this branch) | `/try/` (QEMU on WebAssembly) |
|---|---|---|
| Bundle, compressed (what a visitor downloads) | **10.3 MB** brotli, 12.7 MB gzip | **105.1 MB** (the published `.tar.gz`; 106.0 MB served, 310.8 MB unpacked) |
| Page opened to the login screen | **1.05 to 1.14 s** Chrome, 1.11 to 1.27 s Firefox | no login screen (automatic login) |
| Page opened to the desktop | **about 1.3 s** plus typing (Log in clicked to the desktop: 155 to 169 ms) | 20.6 to 32.5 s Chrome (median 32.2 s), 34.1 to 41.7 s Firefox |
| An app, from its click to its first frame | **115 to 446 ms** (five core apps, both browsers) | Chrome: Calculator 3.7 to 5.1 s, Docs 9.4 to 10.0 s, Paint 10.9 to 11.4 s, Settings 24.1 to 26.4 s. Firefox: Calculator 5.6 to 7.3 s, then the emulator runs out of memory |
| Dragging a window (750 moves at 62.5 a second) | one compositor repaint per move (306 to 314 in each 5 s period, 2.4 to 2.5 ms each); input to the next canvas draw p50 9.1 to 9.6 ms (Chrome), 6.2 to 6.7 ms (Firefox) | one repaint per eight moves (35 to 39 in each 5 s period, about 125 ms each); the canvas drew 16.7 to 18.2 times a second (Chrome) |
| Browser memory, desktop up | **627 to 674 MiB** Chrome, 844 to 860 MiB Firefox | 1,879 to 1,899 MiB Chrome, 2,385 to 2,394 MiB Firefox |
| Browser memory, apps open | **858 to 926 MiB** Chrome with five apps (2,007 to 2,080 MiB committed); 1,294 to 1,331 MiB Firefox | 2,218 to 2,232 MiB Chrome with four apps (3,444 to 3,458 MiB committed); Firefox never had two open |
| What runs | the session, LazyShell and five core apps (Calculator, Docs, Paint, Picture Viewer, Settings) | the whole x86-64 desktop: every app on its menu, Terminal and BusyBox, the system services |
| Browsers checked | Chrome 159, Firefox 163 | Chrome 159 (5 runs, all passed); Firefox 163 (3 runs, all stopped while Docs, the second app, started) |

Both columns were measured on this host, the same way where the pages
allow it: the native page with `tools/wasm/perf.py`, `/try/` with
`tools/wasm/try_perf.py` on its pinned bundle (below, "The `/try/`
numbers"). Memory is the same operating-system figure on both sides.
The measured runs used the driver of commit 7a809adec; the later fixes
(stopping a stuck driver, a terminal that goes back, a failing reader)
passed one Chrome run. The
older `/try/` records are kept at the end of that section as history.

**Decision: `/try/` serves both, with the native page as the default**,
once the native page meets the publishing conditions in "Next steps". The
QEMU bundle stays one link away as "the full desktop". The native page
wins on every measure:

- It is a tenth of the download.
- It shows its login screen in about a second; `/try/` takes 21 to 32 s
  (Chrome; four of five runs about 32 s) to 34 to 42 s (Firefox) to reach
  its desktop.
- Its apps start 25 to 75 times sooner: 0.1 to 0.4 s against 3.7 to 26 s
  for the same four apps.
- It keeps up with a window drag move for move; `/try/` repaints once
  every eight moves.
- With five apps open it holds 0.4 times the browser memory (private
  resident, the same method) that `/try/` holds with four.
- It runs in Firefox, the browser many visitors use. In Firefox 163,
  in this script, `/try/`'s emulator ran out of memory while Docs (the
  second app) started, in 3 of 3 runs.

What it cannot do is why the QEMU bundle stays: it runs five apps, not the
desktop. It has no Terminal or shell (no fork, no pty), no Files, Editor,
System Monitor or web browser, and no network. It also lacks the desktop
services: no clock zone, no clipboard, no elevation. A visitor who wants
those clicks through to the QEMU bundle.

## What was measured, and how

`python tools/wasm/perf.py` (stage WA5) runs the browser harness's own
script (`tools/wasm/browser.py`), judged in full by `browser_judge.py`, so
every measured run is also a gate run. It adds the measures where the
judge does not look:

- **Times** are the driver's, as in WA3b ("What WA3b changed" in
  [portability.md](../architecture/portability.md)). Each is when a
  console line was first seen, counted from the page's opening (the
  navigation) or from the start of the click that waited for it. The
  page and its files come from 127.0.0.1 with `Cache-Control: no-store`,
  so the times leave out any download.
- **The drag** happens once the five apps are up and the last judged shot
  is taken (`host/drag.mjs`, over CDP and WebDriver BiDi):
  - The harness presses the left button on Settings' title bar, found by
    its `UI:RECT name=title:Settings` line.
  - It moves the pointer 750 times, 16 ms apart (12 s). The path goes back
    and forth, so every move moves the window, and ends half a period out.
  - It releases the button.
  - The page keeps every canvas draw of the drag (`web/perf.mjs`): when it
    ended, what it cost, and the time from an input sent to the end of the
    next draw. That next draw is not always the one the input caused, so
    the figure is a bound, not a latency.
  - `xuid` prints its own line, `XUID:COMPOSE`, at its first repaint 5 s or
    more after its last one (`user/src/bin/xuid/meter.rs`). The figure comes
    from the second or a later line printed during the drag, whose period
    holds only drag repaints.
  - Each run checks two things. The window's last `UI:RECT` must be where
    the pointer left it and not where it began. A shot after the drag
    (`dragged.png`) must equal the framebuffer.
- **Memory** is what the operating system counts for every process of the
  browser the harness started (`host/memory.mjs`): its first process, the
  processes that descend from it, and any process that names its profile.
  - For each process it reads the private resident bytes (pages only that
    process holds, in RAM) and the private committed bytes, from Windows'
    raw performance counters. Each sample also checks that every process of
    the tree was counted. A process older than the parent it names is left
    out: Windows reuses a dead process's id, and one stripped-kernel run
    counted the user's own Firefox under Chrome that way before this check
    (its numbers are not used here).
  - The samples are taken at the login screen, at the desktop, with the
    five apps up, and after the drag.
  - The page's Worker count comes from the runner (`workers.mjs`'s
    `onCounts`).
  - The kernel's 1 GiB shared memory is committed only as it is touched,
    so the resident figure is the one to read.
- **The bundle** is what a host serves: the kernel module, the boot volume
  (an MBR disk image holding the programs and packages), and the page with
  every module it loads. Each is measured raw and compressed (gzip level 9,
  brotli quality 11).
  - The kernel is built in the dev profile (`opt-level = 2`, as the x86
    image ships). Its DWARF line tables and name section make up 80% of its
    bytes. A host would serve it without them.
  - A run of the stripped kernel (`perf.py --stripped`) passes the same gate
    in both browsers, on the final page code. Chrome showed the login screen
    at 1,130 ms and started the apps in 125 to 417 ms; Firefox took 1,208 ms
    and 126 to 410 ms.

Chrome ran five times and Firefox seven, one browser at a time, on the build
of this branch. The host was otherwise idle: `perf.py` waits for 8 GB free
and for no QEMU or other headless browser before each run. The ranges are
the lowest to the highest over the runs, and all twelve passed the judge.

A pre-existing race failed three of ten Firefox runs in two earlier rounds,
with a different drag, and no Chrome run. Those runs are not counted.
Right after the login, LazyShell asked `xuid` to set the taskbar geometry of
the closing login window. `xuid` had just reaped that window, and the
call's `ENOENT` printed `SHELL:ICONGEOM:FAIL err=2`, which the judge treats
as fatal. It happens before any measure. The gate (`browser.py`) can meet
it too.

```bash
python tools/wasm/browser.py                                     # build, and one gate run
python tools/wasm/perf.py --no-build --runs 5 --browsers chrome
python tools/wasm/perf.py --no-build --runs 7 --browsers firefox --name perfff
python tools/wasm/perf.py --no-build --runs 1 --stripped --name stripped
```

The host had an Intel Core Ultra 7 270K Plus (24 threads), 31.4 GB of RAM
and Windows 11 Pro. Chrome 159.0.8154.59 and Firefox 163.0 both ran
headless. The user's own desktop Firefox (21 processes, not the harness's)
was open throughout and counts in neither figure.

## The native page in detail

### Bundle

| Part | Raw | gzip -9 | brotli -q 11 |
|---|---:|---:|---:|
| `kernel.wasm` as built (with DWARF) | 25,562,851 | 6,022,710 | 4,358,119 |
| `kernel.wasm` without custom sections | 4,945,324 | 775,356 | 564,870 |
| `volume.img` (boot volume) | 56,623,104 | 11,886,640 | 9,720,506 |
| The page and the modules it loads (14 files) | 71,865 | 23,430 | 20,619 |
| **Total, stripped kernel** | **61,640,293** | **12,685,426** | **10,305,995** |

The volume's 56.6 MB is mostly empty ext2 space. It carries:

- 15 native programs, 5.7 MB: `init`, the WA2 services, `xuid`, `inputd`,
  `pkgd`, `mimed`, `logind` and the boot's two WASI fixtures.
- The login screen and LazyShell, 6.0 MB (2.7 and 3.3 MB).
- The five core packages' archives, 8.0 MB: Calculator 1.1, Docs 1.4,
  Paint 1.6, Picture Viewer 2.7 (`lrplay` with its pictures) and
  Settings 1.2.

The app modules inside the archives are Calculator 2.7 MB, Docs 3.6 MB,
Paint 4.0 MB, `lrplay` 6.2 MB and Settings 3.1 MB. Each is built in release
mode with `opt-level = "z"` and fat LTO, and stripped.

### Times

| | Chrome 159 (5 runs) | Firefox 163 (7 runs) |
|---|---|---|
| Page opened to the login screen (`GREETER:UP:PASS`) | 1,053 to 1,140 ms | 1,114 to 1,267 ms |
| Log in clicked to the login accepted | 41 to 58 ms | 46 to 67 ms |
| Log in clicked to the desktop (`SHELL:UP:PASS`) | 163 to 168 ms | 155 to 169 ms |
| Menu row to `UP`: Calculator | 124 to 140 ms | 115 to 130 ms |
| Docs | 182 to 206 ms | 158 to 183 ms |
| Paint | 228 to 242 ms | 204 to 220 ms |
| Picture Viewer (`lrplay`) | 429 to 446 ms | 397 to 428 ms |
| Settings | 351 to 410 ms | 350 to 396 ms |

These agree with WA3b's single runs (portability.md).

### Dragging a window

The test dragged Settings (its content 660 by 560 pixels) over the other
four apps and the wallpaper, with 750 moves 16 ms apart:

| | Chrome 159 | Firefox 163 |
|---|---|---|
| Compositor repaints in a 5 s period of drag | 306 to 312 | 307 to 314 |
| Pixels per repaint | 381 thousand | 380 to 381 thousand |
| Compose, per repaint (`xuid`, in its Worker) | 1.77 to 1.84 ms | 1.63 to 1.68 ms |
| Present, per repaint (the kernel's copy to the framebuffer) | 0.61 to 0.74 ms | 0.66 to 0.79 ms |
| The worst repaint of the period (compose plus present) | 6.3 to 7.1 ms | 6.3 to 7.1 ms |
| Canvas draws during the drag | 871 to 947 (72 to 79 a second) | 1,441 to 1,473 (120 to 123 a second) |
| Time between canvas draws, p50 / p95 / max | 12.4 to 12.5 / 29.1 to 31.9 / 34.1 to 42.1 ms | 4.9 to 5.1 / 18.6 to 22.9 / 43.8 to 104.1 ms |
| A draw's cost (copy and `putImageData`), p50 / p95 / max | 1.2 to 1.3 / 1.8 / 2.1 to 2.9 ms | 0.7 to 0.8 / 1.1 / 2.2 to 2.8 ms |
| Input sent to the end of the next draw, p50 / p95 / max | 9.1 to 9.6 / 10.2 to 10.4 / 12.3 to 21.2 ms | 6.2 to 6.7 / 9.3 to 10.3 / 13.2 to 34.2 ms |
| How late the driver sent a move against its schedule, p95 / max | 16 to 17 / 20 to 27 ms | 13 to 14 / 68 to 100 ms |

How to read it:

- **The guest kept up.** A move every 16 ms makes 312.5 moves in a 5 s
  period, and the compositor repainted 306 to 314 times: once a move. Each
  repaint took about 2.4 to 2.5 ms of the 16 ms budget (compose plus present). The
  worst took 7.1 ms.
- **Draws per second are a headless artefact.** A headless browser does not
  pace animation frames to a display, so the canvas draws whenever damage
  is pending. That gave about 1.2 draws per repaint in Chrome and 1.9 in
  Firefox. In a visible tab the draws are capped at the display's rate,
  which this run did not measure.
- **The driver was late too.** It sent moves up to 27 ms (Chrome) and
  100 ms (Firefox, over BiDi) behind their schedule. A late move leaves a
  gap the page cannot fill, which may explain the longest gaps between
  draws (42 ms and 104 ms). Not proven: the moves' send times and the
  draws are on different clocks, and the harness does not pair them.
- The canvas equalled the framebuffer at every judged shot and after the
  drag. The `dragged.png` shots, read, show Settings moved from (208, 152)
  to (48, 197) with the pointer on its title bar, in every run.

### Memory

Browser memory is the private resident bytes summed over every process of
the browser:

| | Chrome 159 | Firefox 163 |
|---|---|---|
| The login screen | 572 to 590 MiB (11 processes) | 952 to 1,010 MiB (12) |
| The desktop | 627 to 674 MiB | 844 to 860 MiB |
| Five apps up | 858 to 926 MiB (largest process 695 to 764) | 1,294 to 1,331 MiB (largest 919 to 956) |
| After the drag | 879 to 900 MiB | 1,275 to 1,550 MiB |
| Committed, five apps up | 2,007 to 2,080 MiB | 2,576 to 2,612 MiB |
| The page's Workers, five apps up | 24 alive (79 threads started) | 24 alive (79) |

Each app's own memory at its first frame is the same in both browsers
(its `WASM:MEM` line): Calculator 3.9 MiB, Docs 17.1, Paint 14.5,
Picture Viewer 60.0 and Settings 11.9, 107 MiB in all. LazyShell uses
21.5 MiB and the login screen 4.2.

Opening the five apps raised Chrome's resident memory from 642 to 869 MiB
(medians), a rise of 227 MiB. Their own memory accounts for 107 MiB. The
other 120 MiB, about 24 MiB per app, is the Worker, the compiled module
and the buffer copies. In Firefox the rise was 466 MiB, about 72 MiB per
app beyond its own memory. Firefox's figure also grew during the drag (to
1,550 MiB in one run), which the 1,400-odd canvas draws' discarded images
would explain. Its login-screen figure is above its desktop figure in every
run.

The risk table said "a Worker per thread costs about 12 MB on Node, and the
page's figure is unknown". It is now known: the desktop with five apps runs
24 Workers in 858 to 926 MiB of Chrome and 1,294 to 1,331 MiB of Firefox.

With the same method on `/try/` (below), the native page with five apps
holds 0.38 to 0.42 times `/try/`'s Chrome resident memory with four, and
0.58 to 0.60 times its committed memory. PR #1065's "tab private memory"
(3,289 MiB with one app, then 3,533 MiB with two) sits next to `/try/`'s committed figure
(3,444 to 3,458 MiB with four), which fits the reading that it counted
committed memory.

## The `/try/` numbers

`/try/` was measured on its pinned bundle, `lazyos-web-try-dd7d547b866d.tar.gz`
from the `web-try` release (the asset `pages.yml` pins). Its sha256 was
checked against the pinned digest before it was unpacked.

### How

`python tools/wasm/try_perf.py` serves the unpacked bundle from 127.0.0.1
(`host/bundle_server.mjs`) and drives it in a headless browser
(`host/try_page.mjs`, over the same CDP and WebDriver BiDi drivers). The
server sends COOP/COEP and `Cache-Control: no-store`, and serves the
`.gz` files with `Content-Encoding: gzip`, as the bundle's own service
worker does, so the times leave out any download, as on the native page.
Where the two pages differ, the harness follows the native page's measure
as closely as this page allows:

- **Lines.** The emulator's serial port goes to the page's xterm.js
  terminal. A script loaded before the page keeps that terminal, and the
  driver reads its newly finished lines every 100 ms. A line's time is
  therefore up to about 100 ms, plus one round trip to the browser, after
  it was printed; the native page's times are console events.
- **The desktop** is `SHELL:UP:PASS`. The guest logs `user` in by itself.
  It prints `PKGD:PROVISION:DONE` 6 to 21 s earlier (about 13 s in four
  of the five Chrome runs), while its splash is
  still up; the older records' 16 to 19 s timed that milestone (14.4 to
  19.5 s here in Chrome, 20.8 to 21.2 s in Firefox).
- **Apps** are launched from LazyShell's Start menu, as on the native
  page, and timed from the first press on the app's row to its
  `UP` line. The image's menu has Calculator, Docs, Paint and Settings but
  no Picture Viewer, so four apps are compared, not five.
- **The pointer.** The page takes relative moves, and the emulator adds up
  the moves it has not yet taken. The driver pushes the pointer into the
  top-left corner first, so its later moves land on known pixels. The
  image prints no `UI:RECT` lines, so the coordinates are fixed ones read
  from shots, and the drag check is looser than the native page's: the
  title bar's colour must be found on both sides of the release point in
  `dragged.png` and gone from the press point. The drag itself has the
  native page's path (750 moves 16 ms apart), and its repaints come from
  the same `XUID:COMPOSE` lines.
- **Memory** is the same `host/memory.mjs` figure, sampled at the desktop,
  with the four apps up and after the drag.
- The page itself reads its whole terminal (up to 20,016 rows) every
  500 ms for its status line. That main-thread cost is part of `/try/`,
  not of the harness, and the native page has none like it.

```bash
python tools/wasm/try_perf.py --bundle <unpacked> --tarball <the .tar.gz> --runs 5 --browsers chrome --name try
python tools/wasm/try_perf.py --bundle <unpacked> --tarball <the .tar.gz> --runs 3 --browsers firefox --name tryff
```

Chrome ran five times and Firefox three, one browser at a time, on the host
described above, with no other QEMU or headless browser running.

### Bundle

| Part | Served (gzip) | Raw |
|---|---:|---:|
| `qemu-system-x86_64.wasm` (the emulator) | 14,665,453 | 41,388,383 |
| `qemu-system-x86_64.data` (the disk) | 90,902,848 | 268,746,240 |
| `out.js` and the rest of the page | 481,386 | 661,927 |
| **Total** | **106,049,687** | **310,796,550** |

The release asset (`.tar.gz`) is 105,144,984 bytes. The native page's
equivalent figure is 12,685,426 bytes gzip (10,305,995 brotli): 8.4 times
less.

### Times

| | Chrome 159 (5 runs) | Firefox 163 (3 runs) |
|---|---|---|
| Page opened to the kernel's first line (`INIT:`) | 5.3 to 6.6 s | 7.4 to 7.6 s |
| Page opened to the automatic login | 12.8 to 17.5 s | 17.9 to 19.5 s |
| Page opened to the desktop (`SHELL:UP:PASS`) | 20.6 to 32.5 s (median 32.2 s) | 34.1 to 41.7 s |
| Menu row to `UP`: Calculator | 3.7 to 5.1 s | 5.6 to 7.3 s |
| Docs | 9.4 to 10.0 s | did not start |
| Paint | 10.9 to 11.4 s | not reached |
| Settings | 24.1 to 26.4 s | not reached |

One Chrome run reached the desktop 12 s before the other four, which all
took 32.2 to 32.5 s; it was ahead at every mark (provisioning done at
14.4 s against 18.7 to 19.5 s). The cause was not found.

**Firefox fails while the second app starts.** In all three runs
Calculator started. Docs' row was clicked, its window opened and the guest
went on printing for 12 to 13 s; then it went silent, and Docs never
printed `DOCS:UP:PASS`. During that time the page logged "out of memory" from the emulator's
`instantiate_wasm`, under `tcg_qemu_tb_exec` (its code generator compiles
each block of guest code into a small WebAssembly module), and a pthread
Worker's error (the harness does not place it among the guest's lines).
Whether a second app, the time elapsed or the amount of code compiled
sets it off is not known. Two earlier runs with an older driver failed
the same way.

### Dragging a window

Settings (about 660 by 560 pixels, as on the native page) was dragged over
the other three apps, in Chrome:

| | Chrome 159 (5 runs) | The native page, Chrome 159 |
|---|---|---|
| Compositor repaints in a 5 s period of drag | 35 to 39 | 306 to 312 |
| Pixels per repaint | 394 to 405 thousand | 381 thousand |
| Compose, per repaint | 81.0 to 82.8 ms | 1.77 to 1.84 ms |
| Present, per repaint | 38.7 to 50.8 ms | 0.61 to 0.74 ms |
| The worst repaint of the period | 155 to 190 ms | 6.3 to 7.1 ms |
| Canvas draws during the drag | 202 to 220 (16.7 to 18.2 a second) | 871 to 947 (72 to 79 a second) |
| How late the driver sent a move, p95 / max | 12 to 14 / 15 to 19 ms | 16 to 17 / 20 to 27 ms |

The guest did about the same work per repaint on both pages, and on
`/try/` each repaint took about 50 times longer (compose alone about 45):
emulated x86-64 code against native
WebAssembly. With a repaint every 125 ms or so, the window followed the
pointer in steps of eight moves. Every run passed the moved check, and one
run's `dragged.png`, read, shows Settings moved with the pointer on its
title bar. No drag ran in Firefox.

### Memory

| | Chrome 159 (5 runs) | Firefox 163 (3 runs) |
|---|---|---|
| The desktop, private resident | 1,879 to 1,899 MiB (8 to 11 processes; largest 1,767 to 1,790) | 2,385 to 2,394 MiB (12 processes; largest 1,936 to 1,965) |
| The desktop, committed | 3,108 to 3,160 MiB | 4,548 to 4,601 MiB |
| Four apps up, private resident | 2,218 to 2,232 MiB (largest 2,104 to 2,119) | not reached |
| Four apps up, committed | 3,444 to 3,458 MiB | not reached |
| After the drag, private resident | 2,220 to 2,241 MiB | not reached |

Against the native page, on the same figure: at the desktop `/try/` holds
2.8 to 3.0 times the Chrome memory and 2.8 times the Firefox memory; with
apps open (four against five) it holds 2.4 to 2.6 times Chrome's.

### Earlier records (history)

These came before the measurement above and are kept as the history of the
bundle:

- **Size.**
  - PR #1064 gives about 100 MiB per first visit, a 192 MiB OS volume, and
    an 87 MiB compressed disk package (`.data.gz`).
  - The B0 spike (2026-12-03, `docs/browser-plan.md` section 13 of the
    in-browser tooling, outside this repository) found an emulator of
    41 MiB of WebAssembly built with `-g` (14 MiB gzipped) and a 256 MiB
    disk (86 MiB gzipped). The pinned bundle's are the same to within a
    few percent.
- **Times** from page load to `PKGD:PROVISION:DONE`, on a provisioned
  disk:
  - 16.6 s on 2026-12-03 (Chromium, localhost, a single run).
  - 17 s on 2026-12-05 (the container).
  - 16.0 and 19.0 s on 2026-12-15 (headless Chrome, a local copy of the
    site). These come from a before-and-after pair of a LazyOS change in
    the spike's directory, not two runs of one build.
  - App starts on 2026-12-05, with the emulator's patched JIT limits:
    Paint 8 s, Settings 15 s, System Monitor 14 s. With the original
    limits, Settings took 27 s and Paint did not start.
  - App starts on 2026-12-15: Editor 12.4 and 13.4 s, System Monitor 44.7
    and 22.6 s.
  - All of these are double-clicks on desktop icons, not Start-menu rows.
- **Pointer.** A motion written into the emulator's ring reached the
  guest's framebuffer in a median 27 ms (9 to 36, twelve runs,
  2026-12-03), and "about 30 ms" on 2026-12-05. The idle desktop draws
  0.4 frames a second and keeps about half the emulated CPU busy.
- **Memory.** Chrome's "tab private memory" was 3,289 MiB with Settings
  open and 3,533 MiB after System Monitor (PR #1065). The emulator reserves
  a fixed 2,300 MB heap. Its worst case, at the JIT's 50,000-block cap, is
  about 4.2 GB.

## What the native page lacks

These come from the "Left" lists of
[portability.md](../architecture/portability.md) (WA3b, WA4b2, WA4c):

- **No Terminal or shell.** WASI has neither fork nor a pty. On this target
  the Linux personality runs only WASI modules, so it cannot run BusyBox,
  an x86-64 Linux program. The console login is out too.
- **Five apps.** Files, Editor, System Monitor, the browsers (`webd` and
  WebKit), the games and every third-party program are not built for the
  target. An app cannot spawn a process. LazyShell's desktop icons for
  Files, Terminal and Editor lead nowhere.
- **No network.** The page has no NIC and no `netd`.
- **Missing desktop services.** `timed`, `elevd`, `healthd`, `clipboardd`
  and `sysmond` are not on the volume, and `init` gives each up after five
  tries. So there is no elevation prompt, no clipboard and no clock zone.
- **Nothing persists.** The volume is in memory, so a reload boots fresh.
  Logging out, a second login and the first-boot setup are not driven in
  the page.
- **Not tested**: Safari, a mobile browser, a visible tab's frame pacing,
  a slow network.

`/try/` has none of these gaps: it runs the real x86-64 image. Its weak
points are time and memory.

## Decision

Serve both: **the native page at `/try/` by default**, with a link to the
QEMU bundle as "the full desktop (slower; Terminal and every app)".

- A first visit downloads 10 MB instead of 105 MB. The login screen is up
  in about a second instead of after a 21 to 32 s boot (34 to 42 s in
  Firefox),
  which decides whether people wait for the page or leave it.
- The native page starts apps in 0.1 to 0.4 s against 3.7 to 26 s, and
  it keeps up with a drag move for move where `/try/` repaints seven to
  eight times a second.
- With five apps open it holds under 1 GiB of Chrome resident (2 GiB
  committed). `/try/` holds 2.2 GiB resident and 3.4 GiB committed with
  four, which puts it at risk on an 8 GB machine.
- In Firefox 163 `/try/` did not get a second app up in 3 of 3 runs: its
  emulator ran out of memory compiling code. The native page runs all five there.
- The QEMU bundle stays because the native page demos five apps, not
  LazyOS. A curious visitor tries the Terminal, the shell, the other apps
  and the network next. Offer the QEMU bundle beside the native page, and
  say on its link that it may fail in Firefox until that failure is
  understood and fixed.

Re-measuring `/try/` did not change the decision; it widened the gap. The
recorded 16 to 19 s timed an earlier milestone (provisioning done, splash
still up), and measured on the same terms `/try/` is slower and larger
than its records said, and fails in Firefox.

## Next steps

Nothing on the live site changed in this stage. Before the native page can
be the default:

1. **A publish build.** Use the stripped kernel (`perf.py --stripped`
   passes) and build every program with trimmed paths
   (`CARGO_UNSTABLE_TRIM_PATHS=true`, `CARGO_PROFILE_*_TRIM_PATHS=all`).
   Without them, panic strings carry local build paths; `/try/`'s disk had
   to be scanned for them. A release-profile kernel is worth a try for size.
2. **Headers on Pages.** GitHub Pages sends no COOP/COEP headers, and the
   page needs `SharedArrayBuffer`. So the page must carry a service worker
   like the QEMU bundle's `coi-sw.js`, which can also decompress
   pre-compressed files.
3. **`pages.yml`.** Publish the native bundle from CI; unlike the QEMU
   bundle, it builds from this repository. Move the QEMU bundle to
   `/try/full/`, add the link to it, and keep its pinned digest.
4. **Safari**, and a run of the drag in a visible tab (frame pacing to the
   display), before switching the default.
5. **The login race** above (`SHELL:ICONGEOM:FAIL` on a reaped login
   window). LazyShell should not report `ENOENT` for a window that is
   already gone.
6. **The gaps that matter most to a visitor**, in this order: the missing
   desktop services on the volume (clipboard, clock), Files, and
   persistence of the volume across reloads (OPFS or IndexedDB).
7. **`/try/` in Firefox.** Its emulator's code generator fails with "out
   of memory" when it instantiates a block's module, about 12 s into
   starting the second app (`instantiate_wasm` under `tcg_qemu_tb_exec`, in a pthread
   Worker). Find what sets it off; until it is fixed, the "full desktop"
   link warns Firefox users.
