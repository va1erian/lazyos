# webd

`webd` is the per-session daemon that owns WebKit and gives other apps **light views** (an app hands it a page
of HTML and gets the page's pixels back in shared memory, plus a few page events) and **full views** (what a
browser needs: navigation over the network, a profile, dialogs, downloads, notifications, content blocking,
frames that carry only what changed). Plan, security model and the phases: [`webd-plan.md`](webd-plan.md). This
file is the as-built description of the program (P2 slices 2 and 3) and of its clients: Mail (P3:
`xui_app::lightview`, [`mail.md`](mail.md)) on light views (Docs was one until it moved to `xui-markdown`,
[`xui-docs.md`](xui-docs.md)), the test client
Web View Test on full views ("Full views", below). The interfaces are
[`idl/webd_light.midl`](../idl/webd_light.midl) (served as `app.os.lazy.webd.light`) and
[`idl/webd.midl`](../idl/webd.midl) (`os.lazy.webd.view.v1` and its scopes, served as
`app.os.lazy.webd.view`), the portable service is `xui-app/crates/webd` (`xui-webd`), the engine half is
`webkit/port/webd/abi.cpp`, `abi_full.cpp` and `sink_full.cpp` ([`webkit/README.md`](../webkit/README.md),
"webd's engine half").

## What runs

```
 client app                                 webd (os.lazy.webd, one per session, resident, no window)
 (any label that lists                       first thread: the service (Rust, xui-app/webd)
  os.lazy.webd.light.v1)  --- Messenger --->    registry name app.os.lazy.webd.light, init's lifecycle line
        ^   CreateView / LoadHtml / input        xui-webd: view table, quotas, slot state machine
        |   events on the channel it moved in            |  webd_engine_*  (queue work, never wait)
        '-- Frame(slot) / State / LinkClicked ...       v
                                                  second thread: WebKit's run loop (C++, abi.cpp over the engine)
                                                         |  fork+exec, confined labels
                                              app:os.lazy.webd/webprocess (one per client app and profile, fonts only)
                                              app:os.lazy.webd/networkprocess (one for every profile)
```

* **Package** `xui-app/packages/webd` (`os.lazy.webd`): `resident = true`, `autostart = true`, `abi = "linux"`. `init`
  starts it with `--background` at login and stops it with a `Quit` (a hard 3 s grace) or `SIGTERM`; the shell
  gives every running resident app a tray item, so webd has one and no tray code. There is no window.
* **Program** `webd-app` (`webkit/port/webd/main.cpp`, linked with `libxui_webd_host.a`): about 75 MB, loaded whole
  into RAM. **The first thread runs the service**, not WebKit: `init` and the shell know an app by its first
  thread (a lifecycle `Watch` from another thread is `ESRCH`, as is a notification), so the registry name and
  the lifecycle line live there. WebKit's run loop runs on a thread `main.cpp` makes (8 MiB stack); the Rust
  half calls `webd_engine_*` (each only queues a task for the loop) and the engine calls `webd_ui_*` back on
  that thread, where the callbacks copy and queue (`xui_webd::events::EventQueue`).
* **No network for a light view.** `os.lazy.webd.light.v1` has no way to ask for one, and the engine refuses
  every load but `data:`, `blob:` and `about:blank` (`webd-abi-test network`). Since slice 3 the manifest gives
  the NetworkProcess the network, the resolver's files, the certificate bundle and the profiles' folder: a
  full view whose client holds a network scope uses them. A full view without one carries the light views'
  lock too (`webd-abi-test nonet`). The image needs no network stack for light views (`LAZYOS_WEBD=1` does not
  ask for `LAZYOS_NETD`); a full view that loads from the network needs one (`run_demo.py --net`).

## Warm start

WebKit starts the NetworkProcess and a WebProcess only for a view, so the first window of LazyWeb (or Mail, or
Docs) used to wait for both programs to load and come up. On a 1-CPU WHPX guest with the desktop settled, that
was about 1.25 s of the 2.05 s from LazyWeb's launch to its start page; the start page itself loads in about
0.2 s. Four seconds after its run loop turns (`kWarmDelayMs`, `webkit/port/webd/main.cpp`: by then the session's
own programs have started), webd starts both ahead of any view (`webkit/port/webd/warm.cpp`):

* the **NetworkProcess**, by asking an in-memory data store for it (one NetworkProcess serves every store on this
  port);
* one **prewarmed WebProcess** (`WKContextWarmInitialProcess`). WebKit gives it to the first page that needs a
  process (`WebProcessPool::tryTakePrewarmedProcess`) and binds it to that page's data store then. It has no
  page and no store until a view takes it, and only that view's client ever gets it.

The warm-up is skipped when a view was made first (`WARM:SKIP:view`: that view launched its processes itself) and
on a host without a children's folder (`WARM:SKIP:environment`: the processes would inherit an environment
decided later). A taken WebProcess is not replaced: WebKit's automatic prewarming stays off, so an idle session
holds one spare WebProcess at most, and only until the first view. A second client, or a view after the first
one's process ended, starts cold as before. The processes are the same programs under the same labels as
without the warm-up, ended at quit like any other (`CHILD:...:GONE`). Their cost is the memory of the two idle
processes for a session that never opens a web view (their program text is the page cache's). A warm-up not yet
run when the host is stopping is dropped (`WARM:SKIP:quit`). WebKit refuses the prewarmed process to a page whose
JavaScript feature flags are not the defaults (no view of webd sets any): such a page launches its own.

Measured with `tools/screenshot/examples/lazyweb_warm_start.json` (the desktop settles 25 s, then the Terminal
launches LazyWeb; WHPX, 1 CPU, 4 GiB), from `INIT:LAUNCH:PASS app=os.lazy.lazyweb` to `INFO:TIME:nav=1`: 2.05 s
before, 1.03 s after (three settled boots each; webd's own clock, view to page loaded: 1.6 s before, 0.85 s
after); the first boot after provisioning, 4.1 s before, 2.05 s after. `TERM:UP` and `WEBD:UP` come no later.
`webd-abi-test warm` and `warmlight` check that a full and a light view take the warmed processes.

## The real Messenger binding (`xui-app/webd`)

The portable service takes a `Fabric` (events out, buffers in) and a `Call` per request; this crate is its host:

| Piece | File | What it does |
|---|---|---|
| requests | `serve.rs` | `xui_app::server::Server::register("app.os.lazy.webd.light", ...)`, `poll`, `Service::handle`, `reply` (a oneway message's reply is dropped); the kernel-stamped `SenderId` becomes the `Origin` |
| events | `fabric.rs` | `Fabric::send` is a oneway `msg_send` on the channel the client moved in (`-EAGAIN` slow, `-EPIPE` gone); a slot is `buffer_map` of the client's buffer, checked against the size the kernel reports, unmapped and closed on drop; `LoadHtml`'s bytes are read and the handle closed |
| lifecycle | `serve.rs` | `resident::Lifecycle::watch()`: `Quit` ends the loop, `Reopen("/selftest")` or `Reopen("/memory")` runs the built-in client |
| engine | `xui-webd` `ffi` | `FfiEngine` over `webd_engine_*`; `webd_ui_*` feed one `EventQueue` |
| doorbell | `doorbell.rs` | an `eventfd` (below) |
| watchdog | `heartbeat.rs` | a task posted to WebKit's main thread every 2 s while a view exists; unanswered for 20 s means the engine is hung (below) |
| markers | `lines.rs` + `serve.rs` | the service's notes as `WEBD:*` lines |

### Wake-up

The service thread parks in **one** wait set (`xui_app::park`) on three things: its registered endpoint (a
request), `init`'s lifecycle channel (`Quit`) and an `eventfd` descriptor, with a one-second deadline. A Messenger
handle belongs to the thread that made it, so the engine's thread cannot touch the first two; but descriptors
are shared (`CLONE_FILES`), and a `write` to an eventfd wakes the wait. So:

* the `EventQueue` rings the doorbell after every event the engine queues (any thread: a frame, a state, a link
  click, a lost view, an engine marker) and the SIGTERM handler rings it (a bare `write`, async-signal-safe);
* a pass is: clear the doorbell, answer every queued request (at most 256, so a client flooding input cannot
  starve the rest), `pump` the queue into events, look at the lifecycle line, run the watchdog, park. The clear
  comes **first**, so a ring that lands during the pass leaves the descriptor readable and the next park returns
  at once: no wake-up is lost, none is spent twice on an empty queue;
* the one-second deadline runs the `Ping`s that find a dead client (`EPIPE`) and the watchdog's probes.

Idle cost: see "Measured", below.

### Engine loss

A web process that ends is `webd_ui_view_lost` for each of its views (the engine's job; the service answers
`ViewLost` and `ENODEV` until `DestroyView`). The engine as a whole is lost when WebKit's main thread stops
turning, and the service notices without help from the engine: the watchdog posts a probe task with
`webd_engine_run_on_main` every 2 s while a view exists, and a probe unanswered for 20 s is a hang. A hung
loop cannot be asked to quit and cannot be restarted in place, so the service says `WEBD:HANG:FAIL`, calls
`Service::engine_lost()` (every view gets `ViewLost(Other)`), and the program exits with status 4; the clients'
channels close. **The C ABI did not grow** (`webd_abi.h` is unchanged): a callback for "the network process
ended" was considered and dropped, because WebKit restarts the network process on demand and an idle light
view does not depend on it.

## Markers

The Rust glue prints (channel `Webd`, `libs/tracefmt`, through `xui_app::trace`); the engine's own lines
arrive as `WEBD:NOTE:<line>`.

| Line | Meaning |
|---|---|
| `WEBD:UP:PASS` | the host is up (doorbell made, engine started) |
| `WEBD:SERVE:app.os.lazy.webd.light` | the name is registered |
| `WEBD:SERVE:app.os.lazy.webd.view` | the full interface and its two scopes are registered (`SERVE:FAIL` leaves the light views working) |
| `WEBD:WATCH:WARN:...` | no lifecycle line (started by hand, not by `init`): only `SIGTERM` ends it |
| `WEBD:VIEW:CREATE client=<label> view=<id>` | `CreateView` (`<label>` is `app:<system_name>` for webd's own label, `label#<id>` for another app (the credential gate names
a label only to its holder or to `CAP_SETUID`), `none` for an unlabelled caller) |
| `WEBD:VIEW:DESTROY view=<id>` | the view ended: `DestroyView`, the client died, or the service stopped (a `NOTE` says which) |
| `WEBD:LOST view=<id> reason=<refused\|crashed\|memory\|other\|unknown>` | the engine gave the view up |
| `WEBD:NOTE:<text>` | a refusal, a dropped frame (rate limited), or an engine marker |
| `WEBD:NOTE:full view=<id> <what>` | a full view's page did something the service decided about: `held`, `held refused`, `held expired`, `hand-off`, `hand-off refused`, `dialog dismissed`, `toast`, `toast refused` (rate limited) |
| `WEBD:NOTE:WARM:NETWORK`, `WEBD:NOTE:WARM:WEB` / `WEBD:NOTE:WARM:SKIP:<view\|environment\|quit\|thread>` | the engine's processes were started ahead of the first view / were not, and why ("Warm start") |
| `WEBD:HANG:FAIL:...` | the watchdog fired |
| `WEBD:QUIT:REQUESTED grace_ms=<n>` / `WEBD:QUIT:PASS` | `init` asked / the program ended cleanly with no engine process left (`QUIT:FAIL:status=.. engine processes left=..` otherwise) |
| `WEBD:SELFTEST:*` | the built-in client (below) |
| `WEBD:MEM:*` | the process monitor's report, on request (below) |

## The built-in client (`/selftest`)

`rhai` cannot call `CreateView` (a script cannot send a channel or a buffer), and an image should be provable
with no other client, so webd carries one: launching the resident app again with the path `/selftest`
(`rhai -e 'sys::init::launch("os.lazy.webd", "/selftest", 0)'`; `init` answers a second launch of a resident app
with `Reopen(args)`, and `args` must be one absolute path) starts a thread that does what an app does, through
the real road: it resolves `app.os.lazy.webd.light` in its own handle table, moves an event channel in with
`CreateView`, shares two pixel buffers with `AttachSlot` and the page with `LoadHtml`, and waits for `Frame`s
whose middle pixel is the page's background colour. It loads a second page (the slot is reused), then `SIGKILL`s
the web process under the view and expects `ViewLost(Crashed)`, `ENODEV` from a call on the lost view, and a
fresh view that paints again. Each step is a `WEBD:SELFTEST:STEP` line; the verdict is `WEBD:SELFTEST:PASS` or
`:FAIL:<why>`. It runs under webd's own label, so it does not prove the manifest grants a *client* what it needs
(`webddemo` and `tools/webd/run.py` do), and it cannot see the network (`webd-abi-test network` does).

```bash
python tools/run_demo.py --webd                                      # build and boot it (then the command above in the Terminal)
python tools/screenshot/qemu_session.py --image target/lazyos.img --out shots/webd \
    --script tools/screenshot/examples/webd_selftest.json            # image: LAZYOS_DESKTOP=1 LAZYOS_WEBD=1 LAZYOS_UI_PROBE=1 LAZYOS_XUI_AUTOSTART=term
```

## The process monitor (`/memory`)

Where does webd's memory go? One `webd-app` process holds the service, WebKit's run loop and the clients' pixel
buffers; each client app gets a `webprocess` (up to 4 per user) and one `networkprocess` serves every profile,
and they all run copies of big static programs. Adding up each process's resident pages would count the shared
program text once for every process that runs it (it lives once in the program file's page cache, mapped by all
of them: `docs/architecture/virtual-memory.md`, "Shared program images") and each client's buffers twice (in the
client and in webd). So the monitor asks the kernel for **proportional** sizes (`mem::accounting`, system-stats
op 5): a page is divided between the address spaces that map it, counted by their mappings and not by the frame's
reference count (the page cache and a memfd hold a reference of their own, and a buffer in the shared window holds
none). The processes' `memory` figures add up to what the engine really holds.

Launching the resident app again with the path `/memory` (`rhai -e 'sys::init::launch("os.lazy.webd", "/memory", 0)'`,
the same road as `/selftest`) prints one report, nothing else runs between requests:

```
WEBD:MEM:PROC role=service pid=5 threads=9 memory=.. private=.. resident=.. code=.. heap=.. stack=.. shared=.. files=.. tables=.. name=webd-app
WEBD:MEM:PROC role=web pid=9 threads=12 memory=.. ... name=webproce
WEBD:MEM:CLIENT views=2 slots=.. label=app:os.lazy.mail
WEBD:MEM:TOTAL processes=3 memory=.. private=.. resident=.. sharing=..
```

Sizes are bytes. `memory` is the process's proportional share plus its page tables; `private` what only it holds (what
its exit would free); `resident` every page it maps, shared ones in full; `code`, `heap`, `stack`, `shared` and `files`
split the proportional share by what the pages are for (read-only program segments, heap and data, stacks, shared
buffers and shared mappings, private file mappings). `sharing` in the total is how much a plain sum of the resident
sizes would count twice. A `CLIENT` line says what each client holds in the service: its views and the bytes of its
buffers attached to them as slots, which are the `shared` part of webd's own row. The processes are webd and what
descends from it in the scheduler's table; the same figures for every process are in the System Monitor's Memory tab.
Code: `xui-app/webd/src/procmon.rs` (the pure part, host-tested) and `memory.rs` (the kernel reads),
`xui_webd::Service::client_usage` (per client).

## Building and starting

```bash
python tools/webkit/deps.py && python tools/webkit/port.py          # Docker; once (LAZYOS_JSC_VOLUME names the work volume)
python tools/webkit/webd.py                                           # the service library on the host, the link in Docker -> target/xui/xui-webd.elf
python tools/xui/build.py                                             # packages it as os.lazy.webd
python tools/run_demo.py --desktop                                    # every desktop ships webd: built when missing, LAZYOS_WEBD=1 (1 GiB OS volume)
python tools/run_demo.py --webd                                       # webd required (a failed build stops the run), big-app profile
python tools/run_demo.py --webd-demo                                  # + the demo client os.lazy.webddemo (tools/webd/run.py)
python tools/run_demo.py --desktop --no-webd                          # leave it out (LAZYOS_WEBD=0): Docs and Mail say the engine is not running
```

**Every desktop image ships webd** (docs/webd-plan.md P3: Docs and Mail draw their pages with it). `LAZYOS_WEBD` is `1`
(required: the build fails when `target/xui/xui-webd.elf` is missing), `0` (left out) or unset: a desktop ships it
when that file exists and warns when it does not (`build_support/webd_embed.rs`, `Switch`). The switch embeds the
package, `WebProcess`, `NetworkProcess` and `fonts.conf`, and opens webd with every session. `LAZYOS_WEBDDEMO=1`
adds the demo client (`CLIENT_PACKAGES`). In `tools/suites.toml` the flags `webd`, `no-webd` and `webd-demo` are
`test_only`: `base` is the desktop and so already has it. The launcher's Advanced tab has the controls.

## Measured

QEMU with WHPX, 4 GiB of guest RAM, 2026-10-21, an image with the self-test (`webd_lifecycle.json` for the
cost, `webd_selftest.json` for the times). Memory is the kernel's `frames_live` (4 KiB frames, the
`system/stats/memory` topic of `sysmond`); CPU is the task table's ticks (10 ms) and `PROC:EXIT cpu_ms`.

| | |
|---|---|
| **Idle CPU**, no view | the service thread (`webd.elf`) 0 ticks in 95 s; WebKit's four threads together 2 ticks (20 ms) since the start, all of it the rule-list compile at start; **about 0 %**. The one-second park deadline and the doorbell's descriptor wait cost less than a tick per minute |
| **Idle memory**, no view (before the "Warm start" above: it adds the two engine processes 4 s after the start) | 46,895 frames live running, 45,518 with webd stopped, 46,958 after starting it again: **1,377 to 1,440 frames, about 5.4 MiB** of anonymous memory (the program's own text is mapped from the page cache since #942 and is not in `frames_live`: the file's 75 MB are not counted here), and +6 frames (24 KiB) over 60 idle seconds |
| **One view held** (web process, network process, the view) | 54,237 frames: **+7,342 frames, about 28.7 MiB** over idle, and no CPU while it sits (every task 0 ticks) |
| **After `DestroyView`** | 49,315 frames: +2,414 (about 9.4 MiB) over idle stays: the network process and what the engine never frees of a view (docs/webd-plan.md, "What P1 found"); the web process is gone |
| **Cold first view** (before the warm-up) | `LoadHtml` to the first matching frame 1,031 ms (starts the web process; the network process and the rule list were ready) |
| **A view that is up** | `LoadHtml` to frame 32 ms; `Refresh` to frame 31, 33, 34 ms (min, median, max of 20): the Messenger hop out, the engine's paint (a 33 ms pacer) and the hop back. The hops are inside that pacer's noise; a hop alone needs a probe method that does no painting |
| **Whole lives** | `PROC:EXIT` of the web process after two pages and a kill: 30 to 40 ms of CPU |

## Full views (`os.lazy.webd.view.v1`, P2 slice 3)

What a browser needs, through webd: [`idl/webd.midl`](../idl/webd.midl), served with its two scopes as
`app.os.lazy.webd.view`. Every method the light interface has keeps its id and wire shape (the full one appends
fields: `State` has the address, the committed address, back/forward, progress and `secure`; `Frame` has
`whole`, `shift`, `rects` and the scroll offset), and `tools/webd/test_idl.py` holds the two files together.

**Scopes.** A view may reach what the interface its `CreateView` came through allows; the kernel checks the
parcel's interface against the caller's manifest before webd sees the call, as it does for the display's
pointer scope (`xui-app/crates/webd/src/fullconfig.rs`):

| Interface of the `CreateView` | Scheme policy | Profile | Hand-off, downloads, blocking, notifications |
|---|---|---|---|
| `os.lazy.webd.view.v1` (MEDIUM: "Show web pages that you give it") | `DataOnly` only; the view also carries the light views' network lock, so nothing of the page (an image, a fetch, a socket) reaches the network | `""` | no |
| `os.lazy.webd.net.v1` (HIGH: "Load web pages and pictures from the internet") | `Web`, `Origins`, `DataOnly` | `""` | no |
| `os.lazy.webd.browser.v1` (HIGH: "Browse the web with your browsing cookies and history, ...") | any | `""` or `browser` | yes (downloads, blocking and notifications need the `browser` profile; notifications need it on disk) |

Anything outside is `EACCES` at `CreateView`; every other call goes through `os.lazy.webd.view.v1`, which a client
lists with its scope. A light view and a full view live in one table: a call through the other interface finds
"no such view" (`ENOENT`).

**Profiles.** `""` is the client's own and stays **in memory**: webd may not name a client's label (the credential
gate names a label only to its holder) and label ids last one boot, so nothing would find a folder again.
`browser` is the one profile on disk, `$HOME/.apps/os.lazy.webd/profiles/browser` (cookies in
`cookies/cookie.jar.db`, cache, storage); `ephemeral` keeps its data in memory (a private window). The client's own
profile and its private windows are both in memory, with no folder, in the client's one web process group, so the
engine's group-mate match carries a store kind too (`webd_view_config.store_kind`, `WEBD_STORE_OWN` /
`WEBD_STORE_PRIVATE`): a private window is never a related page of the client's own view and shares neither its
cookies and storage nor its process (`webd-abi-test store`; found in the review of 2026-10-22). The engine's
processes start in `profiles/` with `CURL_COOKIE_JAR_PATH=:memory:`, decided once at start
(`webd_engine_start_host`): each persistent profile's cookies are in its own file, which WebKit's curl session
opens per data store (`NetworkSessionCurl.cpp`), never in another's (`webd-abi-test profiles`, and the harness
below). Views of one client, one profile and one **process key** share a web process (the key is
`ViewConfig.process_key`, `""` by default; see "Tabs and the user agent" below); at most **16 web processes per
user** for full views, and below that the gate is the user's memory charge (a new (client, profile, key) triple past
either is `EDQUOT`; a client's own profile and its private windows count as two).

**Tabs and the user agent** (the webd half of [`lazyweb-plan.md`](lazyweb-plan.md) B1). A browser holds a
view per tab, so a client that makes views through `os.lazy.webd.browser.v1` may hold **64 views** (the other
scopes 8); the per-client slot budget (512 MiB) is unchanged, which is why a tab not on screen calls
`DetachSlots` (method 45: every slot is detached as `Resize` does, without a resize and the layout it may cost) and
the tab coming back attaches slots again and asks for a whole frame (`xui_webd_client::FullWebView::detach_slots`
and `reattach_slots`). The reply carries the number of the last `Frame` sent, because frames painted into the old
slots may still be queued and, the size being unchanged, would pass for frames of the new ones: the client ignores
frames up to that number (and bands, which have no number, until a whole frame has been applied).

* **`ViewConfig.process_key`** (field 15) places a view in a web process of its own inside the
  caller's group: views of one client with the same key share a process, other keys never do, `""` is the default
  group. The engine already groups by number, so the service gives each (client, key) its own number
  (`ident::Groups`); a key can only split the caller's own views, never join another client's. At most 64
  printable ASCII bytes and 32 keys held at once per client (`EDQUOT` past that; the process ceiling binds first
  for live views, the key bound for views the engine lost and the client has not yet destroyed). A key's group is
  released with its last view and its number is never reused, so the table is as large as the sites on screen.
  Browser scope only (`EACCES` otherwise: the extra processes are a browser's), and only for the `browser` profile
  kept on disk (`EINVAL` otherwise): the
  engine shares an in-memory store only through a live group mate, so keyed private windows (or "page data in
  memory" mode) would each get a store of their own; those views stay in one process until the engine can key a
  memory store without the group. The shared download saver counts a client's downloads under its default group,
  so a client's cap does not multiply with its keys.
* **`RecoverGroup`** (method 44) ends the web process of a view that shares it (`Recover` refuses that): no page is
  reloaded, every view in the process is reported as ended by request (`ViewLost`, `Other`) and the client makes its
  views again (`View::recoverGroup`, marker `WEBPROCESS:RECOVER:GROUP:<pid>:<views>`).
* **`ViewConfig.user_agent`** (field 16, browser scope only) replaces the engine's user agent (`user_agent_suffix`
  only appends to it); at most 256 printable ASCII bytes, not together with a suffix. **`SetUserAgent`** (method 46)
  changes it from the next load on and `""` restores the agent the view was made with; it is allowed only for a
  view made through the browser scope with a `user_agent` or a `user_agent_suffix`, the views whose site-specific
  quirks (which put a fixed agent on every request) are off (`webkit/README.md`, "User agent"). A browser that wants
  the choice on every tab therefore makes every tab with one of the two; `webkit-remote`'s `browser_config` passes
  neither yet, so it has no per-tab agent and keeps the quirks, until the window's tabs work sets one.
* Not built yet: the parked-view pool for full views (a closed tab still leaves a proxy), `webd_engine_view_pid`,
  and the window's tabs (`xui-lazyweb`).

**Navigation policy** (`policy.rs`, decided on WebKit's thread from rules the service registered,
`events/rules.rs`): `about:`, `data:`, `blob:` always load; `http(s)` per the scheme policy (`Origins`: the listed
`scheme://host[:port]`, an address with a backslash, white space or a control character has no origin); `file:`
and `javascript:` never. Anything else is a hand-off: `Deny`; `Ask` (the engine holds the navigation, the client
gets `NavigationRequested`, no answer in 10 s is a no; a yes loads only an `http(s)` address); `Browser` (webd gives
it to `mimed`, only for the page itself, with a user gesture, within 3 s of real input the client forwarded). A
frame inside the page is allowed or refused, never asked about. A held navigation the service queues over a newer
one of the same view before the client saw it is answered no for the engine (the engine drops its held navigations
only for a true main-frame navigation, not for a new window's), so no page hangs on a forgotten request. The
client's own `Load` and a `LoadHtml` base pass the same policy, and a base is `about:`, `data:`, `http:` or `https:`
only (never `blob:`, which carries the origin of whoever made it). `Origins` limits where the page goes, not what it loads: its sub-resources come from anywhere.

**Questions and news.** `Dialog` waits for `DialogReply` (more than 3 in 10 s are dismissed without asking);
`NewWindowRequested` (nothing opens); downloads go to `$HOME/Downloads` under LazyWeb's naming rules
(`xui-app/crates/downloads`, `lazydownloads`: a `.part` file renamed when every byte arrived, never over another
file; at most 32 under way per client and 256 in all, a finished one frees its place); a page's notifications are
webd's toasts titled with the site (the host, with a port that is not the scheme's own; a host too long for the
title keeps its end, never the leading labels a spoof would fill; the page's words are cleaned of controls and
bidirectional overrides; `lazywebnotify`, the rules LazyWeb also uses), posted only for an origin the view's
profile allowed. webd is the shell's one sender for every client, so each client has a share of the sender's
allowance: 5 toasts on screen, a burst of 3 and one more per 2 s, and per site 3 live and a pace of LazyWeb's
(`limits.rs`); what is over is dropped and the page's notification is told it closed. The permission bar is
`NotifyPermissionRequest` / `NotifyPermission`; WebKit keeps one permission record for the whole context, so a
decision of one profile reads as `Notification.permission` in another, and is then refused at `show`. Content blocking compiles the client's rule lists into the browser profile's store
(`BlockingCompile`), with a per-profile switch and exceptions (`SetBlocking`) and a one-shot `Reload(bypass)`. The
ad-block list's download (`listupdate`) stays with the client that owns the lists (LazyWeb).

**For LazyWeb (P4).** `Recover(view, reload)` is the way out of a page whose process stopped answering
(`Responsive(false)`): the view's web process is ended, and with `reload` the page loads again in a fresh one;
without it the page stays stopped, which the engine reports as the page ended by request (`ViewLost`, reason
`Other`), and the client makes a new view; the engine refuses (`WEBPROCESS:RECOVER:SHARED`) while other views share
the process. `NotifyForget(view, origin)` forgets the profile's decision about `origin` (a view made with
`notifications`; `origin` is checked as in `NotifyPermission`): `Notification.permission` is `default` again and the
site's next request is asked again (`NotifyPermissionRequest`); WebKit's record is the context's, so it goes for
every profile.

**Notifications shown by the app** (`ViewConfig.notify_in_client`, with `notifications`; P4). The shell raises the
app that posted a toast when it is clicked, and an app cannot raise its own window, so a browser posts the page's
notifications itself. webd still keeps the profile's decisions and hands the app only what the profile allowed:
`NotifyShow(notification, origin, page_url, title, body, tag)` (each text cut at 16 KiB; an origin nobody allowed,
or more than 64 open at once in the view, is answered "closed" to the page and never reaches the app), then
`NotifyCancel` (the page closed it) and `NotifyGone` (its object is gone: the toast stays, a click reaches no
script). The app answers with `NotifyState(notification, Shown | Clicked | Closed)`, which runs the page's `show`,
`click` and `close`; `ESRCH` for an id that is over or not the view's, `EACCES` for a view without the flag. webd
posts no toast for such a view.

**LazyWeb is a client** (P4, 2026-10-22). The browser ([`lazyweb.md`](lazyweb.md)) is a plain xui app
whose page is one full view made through the browser scope, in the `browser` profile; it links no WebKit, and the
window's loop reads the view's event channel through an endpoint descriptor the moment webd writes. It uses
`Recover`, `NotifyForget`, `notify_in_client` and `SetBlocking`/`BlockingCompile` as described above, holds the
real-input lock for hand-offs itself (`Handoff.Ask`), and keeps its history, notification choices and ad-block
lists in its own folder. What moved from the old in-process browser, what is lost on upgrade and what is still
missing (tabs, `file:`): [`webd-plan.md`](webd-plan.md), "P4 as built". A client with a full view attaches three
frame slots and two band slots (`SlotPlan`), fewer when the process's shared-buffer limit (`limit.shared_buffer_max`,
eight screens) cannot hold them.

**Frames with damage** (`ViewConfig.deltas`). The paint plan is the window's (`xui-app/crates/damage`,
`lazydamage`, moved out of `xui-webkit` so both keep one set of rules), kept per view by the service
(`webd_paint_*`). A `Frame` with `whole = false` carries `shift` (move that area of the picture by `dx, dy`) and
`rects` (copy each from the slot, where it sits in a whole frame's layout) and the scroll offset the pixels were
painted at; a delta that cannot be delivered (no free slot, a full queue) ends the chain: the queue refuses deltas
until the engine paints a whole frame, which the view asks for when a slot is free
(`events/pictures.rs`, `service/deliver.rs`). Band slots 3 and 4 (`width * min(height, 1024) * 4` bytes) carry
`Band` events. `xui_webd_client::FullWebView` applies all of it to its picture.

**Whole frames go straight into a slot** (`events/canvas.rs`, `service/canvas.rs`; finding 2 of
[`perf/sweep-2026-12-06/web.md`](perf/sweep-2026-12-06/web.md)). The service lends one free frame slot of each
visible view to WebKit's thread, and `webd_ui_frame` converts WebKit's BGRA into it as opaque RGBA, under the event
queue's lock: one read and one write per pixel, where the frame used to be converted into the engine's buffer and
copied twice more (into the queue, then into the slot). The service takes the slot back (`EventQueue::reclaim`,
which takes the same lock, so no write is under way once it returns) before anything could unmap it: `Resize`,
`DetachSlots`, `SetVisible(false)`, a lost or destroyed view, and an `AttachSlot` over it. A client cannot release
or attach over a lent slot, and the service's own copies never pick it, so nothing else writes it while it is
lent; when a delta needs a slot and only the lent one is free, the service takes it back for the delta. A frame of
another size, or one with no lent slot, takes the queued path (converted once into a queued buffer, copied into a
slot by the service). Deltas convert their rectangles once into the queue. The client still copies each frame out
of its slot into its picture: a slot kept as the picture would leave a three-slot view one slot short for every
delta. `WEBD:NOTE:COPY frames= lent= deltas= kb= us=` counts the service's own copies each second and
`INFO:PAINT ... fullus=` the hand-off of a whole frame on WebKit's thread.

**Paint pacing** (finding 4). The engine paints a view at most every 33 ms, except while the person uses it: an
app that sends `SetFrameInterval` (method 47, its screen's refresh interval; LazyWeb sends
`GetOutput.refresh_millihz`'s interval with every view it makes) gets that interval, clamped to 8.3 to 33.3 ms,
for half a second after each key, button, wheel turn or pointer move (`paint.cpp`, `intervalUs`). A hidden or idle
view stays at 33 ms. The pacer thread waits on a `CLOCK_MONOTONIC` condition variable rather than `usleep`, so
input that makes a waiting paint due sooner wakes it, and the kernel's deadline timer ends the wait when it is
due instead of at the next 10 ms tick. The page's process keeps its own cap on display updates (patch `0031`:
33 ms), which patch `0038` lowers to 16 ms while the page has input. Two limits remain there: the 16 ms is fixed
(`LAZYOS_WEBKIT_INPUT_DISPLAY_INTERVAL_MS`), so a 120 Hz screen still gets page updates at about 60 Hz, and the
half second starts only when a display is asked for during an input event, so input that changes nothing at once
(a pointer move whose hover effect starts a frame later) leaves the next displays at 33 ms. The window's
`SetFrameInterval` reaches the UI process only.

**The proof** (`python tools/webd/full_run.py`, 2026-10-22, WHPX, 4 GiB): `os.lazy.webdbrowse` ("Web View Test",
shipped by `--webd-demo`) runs 17 steps against `tools/webd/full_server.py` (plain HTTP on 18081) and the judge
reads the client's markers, the server's request log, the OS volume and a screenshot: navigation, back and
forward; a rule list compiled and the blocked picture kept off the network until the bypassing reload; the
`browser` profile's cookie sent by two of its views and never by the client's own profile, whose own cookie never
reached the `browser` profile; a download whose file in `/home/user/Downloads` has the server's bytes; an alert
and a confirm answered; a `window.open` reported with `gesture=false`; a `mailto:` held and refused; a `CreateView`
with the network through `os.lazy.webd.view.v1` refused, and a view without the network scope that loaded HTML
with a remote picture which never reached the server; a delta frame with `dy=-40` after a wheel turn. No
`LABEL:DENY` of the client or webd; their children's only refusals are the documented optional ones.

| Measured (one run, `WEBDBROWSE:LATENCY`; the client polls every 8 ms, so 8 ms is "within one poll") | |
|---|---|
| `Load` of a page to its first frame (view up, page from the host) | 17, 32 and 25 ms (three runs) |
| wheel turn sent to the first frame after it (20 turns) | min / median / max 7 / 8 / 16, 8 / 8 / 8 and 8 / 8 / 8 ms |
| `Refresh` to frame (10) | 8 / 8 / 8, 8 / 8 / 8 and 6 / 8 / 8 ms |
| the engine's own wheel-to-damage (`w2d`, `INFO:PAINT`) | 2.0-2.1 ms average, 2.4-3.7 ms worst |

What the numbers do not say: they are a simple local page at 800x578; the light self-test's `Refresh` was 31-34 ms
because its pacer had just painted; and LazyWeb's scroll repro (Ars Technica, 2560x1440) was not run through webd
by this harness (no live site in it; LazyWeb became a webd client in P4, whose numbers are in `webd-plan.md`). The
hop costs at most one poll here.

**Not exercised in QEMU** (host-tested only, or in `webd-abi-test`): `Handoff.Browser` through `mimed`, a page's
notifications as toasts (the engine's half passes `webd-abi-test notify`), bands (patch 0030 painted none for a
240 or 40 px scroll in either test), `Origins`.

## Files

`$HOME/.apps/os.lazy.webd/rules/`: the engine's network-lock rule store (a list an earlier start compiled is found by a lookup that
writes nothing, so a full volume does not fail it; one that is missing is compiled, and a failed compile is tried
again by a later light view, `LAZYOS_WEBD_RULES_DIR`, set by `webd_host_init`; the engine has no fallback: without the variable it prints
`FAIL:light:...` and refuses every light view, because a predictable folder in a shared place is not one a lock
may rest on). `$HOME/.apps/os.lazy.webd/profiles/`: where the engine's processes start; `profiles/browser/` is the
`browser` profile (cookies, cache, storage, the content-blocking store). A finished download is renamed in
`$HOME/Downloads`. A light view writes nothing else: no cache, history or cookies.

## Permissions

`xui-app/packages/webd/manifest.toml`, derived from runs of both sessions (`webd_selftest.json`,
`webd_lifecycle.json`) on an image built with `LAZYOS_LABEL_TRACE=1` (every refused call is a `LABEL:DENY`
line, AGENTS.md):

* **Interfaces: `os.lazy.webd.light.v1` only.** The kernel judges every outbound call *and oneway send* by its
  header (`authorize_parcel`, `kernel/src/ipc/syscalls.rs`), so the service's events on a client's channel are
  judged against webd's own label: the permission is the service's, not only the self-test's. A reply is not
  judged and the registration needs nothing (the name is in the app's own namespace, `app.os.lazy.webd.*`;
  a resolve of it is allowed by namespace). Known only by reading the kernel, not by a run: removing the
  entry also stops the self-test's first call, so no run shows the service's send refused. `webddemo`'s
  traced run (another branch) is the check from a client's side.
* **No `LABEL:DENY` for `app:os.lazy.webd` itself** in any run (start, a view, a killed web process, stop,
  start again, SIGTERM).
* **Files:** `write:$HOME/.apps/os.lazy.webd` (the rule store; no `/tmp` fallback was used) and the font reads of the
  page process.
* **The NetworkProcess holds nothing** (`network = []`, `files = []`): it starts, idles and ends, as a light view
  has no network. Its only refusals are the optional one LazyWeb documents (#836, `tools/lazyweb/denies.py`):
  a stat of `/etc/ssl/openssl.cnf`; the page process's are its stats of `/etc`, `/etc/localtime` and
  `/usr/share/zoneinfo` (the time zone probe). None of the fontconfig ones appeared.
* **Full views (P2 slice 3).** The manifest adds `os.lazy.webd.view.v1` (the full views' events go out with it),
  `os.lazy.mimed.v1` (a hand-off), `os.lazy.notify.v1` (the toasts; their clicks come back on the channel webd
  moved in, which needs nothing), `network = ["outbound"]` (a child label holds at most its app's), the resolver's
  files and the certificate bundle, and `write:$HOME/Downloads`; the NetworkProcess gets the network, those reads,
  the app's `profiles/` folder and `$HOME/Downloads` (not the whole app folder: `rules/` holds the network-lock
  store the light views' guarantee rests on, which only the UI process makes and reads;
  `tools/webd/test_manifest.py`). The traced `full_run.py` (all of it but the hand-off and the toasts, which
  no QEMU run exercised: their grants are by reading) showed no `LABEL:DENY` of `app:os.lazy.webd` or of the client,
  and for the children only the optional ones above plus the page process's fontconfig probes
  (`tools/webd/judge.py`, `OPTIONAL_CHILD`). The client, `os.lazy.webdbrowse`, lists `os.lazy.webd.view.v1`,
  `os.lazy.webd.net.v1` and `os.lazy.webd.browser.v1` with the display and input.

## Limits, back-pressure and what grows (from the review of 2026-10-21)

* **Memory a client can cost.** Slots are charged the size the kernel reports for the mapped buffer, not the range
  the client declared, and the sums cannot wrap. Page-controlled text (a link, a copy, a title, an error, an engine
  marker) is clipped at 48 KiB when it is queued, so a script cannot grow webd by refusing navigations.
* **A client that stops reading** is put in a 250 ms back-off after a refused send: webd copies no frames for it and
  asks the engine for no whole frame until a send gets through. `ViewLost` is resent until delivered or the
  client's channel is gone. The client keeps slot releases and input release edges it could not send and resends
  them at each `poll`.
* **The console.** The engine's per-page markers (`LIGHT:LINK`, `LIGHT:REFUSED:*`, `CONFIG:IGNORED:*`, `INFO:*`, the
  hang pings `WEBPROCESS:(UN)RESPONSIVE:*`) are flood-limited; the lifecycle markers (`PROCESS:*`, `FAIL:*`,
  `LIGHT:LOCK:READY`) never are. The engine's repeating lines have a budget of their own, 120 per ten seconds,
  apart from the 20 per ten seconds allowed for the lines a client can cause (a refusal, a dropped frame), so a
  client's refusals cannot silence the paint meter a harness reads, nor the other way round
  (`xui-app/webd/src/lines.rs`, `serve.rs`).
* **The self-test** kills only a web process it can show is its own (two samples agree, it differs from the one
  before the view existed, its view is alone in webd's own group) and refuses with "cannot tell" otherwise: the
  ABI offers only the newest process id. A `webd_engine_view_pid(view)` would make it exact.
* **The parked-view reuse pool (P5), light views only.** A `WebPageProxy` cannot be released on this port
  (`destroyView`), so a destroyed view's proxy is kept. A destroyed **light** view of a client's group, the only
  page of its process all its life, whose process is over, goes to a reuse pool; the same client's next light
  view of the same class adopts it instead of making a new one, so a client looping light `CreateView`/
  `DestroyView` no longer grows webd (`engine.cpp` `poolable`/`parkForReuse`/`takeFromPool`; webd prints
  `NOTE:INFO:POOL:...` under a budget of its own). Full views are **not** pooled: a full view's proxy keeps its
  in-memory store (a private window's cookies), its back/forward list and its content controller, none of which
  this port can reset (found by the P5 review). Full views, related pages (a view that joined a live mate, as tabs
  would), group 0 and views destroyed mid-launch are parked forever as before P5 and still grow with use.
  Reusing a proxy that ever shared a process aborts the UI process (`webkit-views group`). Proven flat over 3016
  create/destroy cycles (`webd-abi-test cycle`). A `webd_engine_view_pid(view)` would still make the self-test's
  process-id guess exact.
* **Memory-pressure gate (P5).** A view that would start a new web process (a full view of a new (client,
  profile) pair, or a client's first live light view) is refused with `EDQUOT` once the user's memory charge is
  within a web process' reserve of the quota (`service/create.rs`, `Service::memory_tight` over
  `webd_ui_user_memory`), so the child's `exec` is not left to fail with `ENOMEM`. webd refuses the new view
  rather than evicting a background one (hidden views already get no paints); the ceiling of 16 web processes per
  user is the coarser bound for full views. Off when the host cannot read the charge.
* **A view destroyed mid-launch (P5).** `destroyView` also ends a process that is still launching (a load was
  asked for and WebKit has no process id yet), which used to run on for nobody behind the parked proxy.
* **Attack harness (P5).** Two halves run in QEMU: the malicious client (`tools/webd/attack_run.py`,
  `os.lazy.webdattack`: reaches scopes it was not granted, floods input, exhausts the view cap) and the malicious
  page process (`tools/webkit/attack_run.py`, a compromised engine process under webd's child labels). The
  client's data-vector attacks (buffer-size lies, cross-client ids, garbage configs, event-queue bounds) stay
  host-tested and seeded-fuzzed in `xui-app/crates/webd/tests`.
