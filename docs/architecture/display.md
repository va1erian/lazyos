# Display, input & mux

**What it is.** Rendering and input: the kernel text console, the two-window
multiplexer (kernel task), the userspace display grant, and the committed
compositor demo. Target toolkit design: [xui-plan.md](../xui-plan.md).

**Key files**

| Path | Role |
|---|---|
| `kernel/src/console.rs` | Framebuffer text console (anti-aliased glyphs) |
| `kernel/src/gfx.rs`, `surface.rs` | Framebuffer access; `RgbaBuffer`/`Surface` double buffering |
| `kernel/src/text.rs`, `font.rs`, `font-atlas/` | Positioned text draws; build-time glyph atlas |
| `user/src/messenger/display/typeface.rs`, `user/build.rs` | `display::Face` (Droid Sans / Serif) proportional anti-aliased text for `xuid` chrome; atlases built from `assets/fonts/` |
| `kernel/src/cursor.rs` | Mouse cursor sprite overlay |
| `kernel/src/input/{keyboard,mouse}.rs` | PS/2 drivers (IRQ1/IRQ12) |
| `kernel/src/mux.rs` | Terminal multiplexer: paints task windows, Tab focus |
| `kernel/src/display.rs`, `display/{abi,screen,input}.rs` | Display device grant, syscall 12, input event queue; surface buffers are created over the `messenger` syscall |
| `kernel/src/display/{bochs,modecfg,modeset}.rs` | Mode setting on QEMU's std VGA from `display.mode` (HiDPI) |
| `user/src/bin/xuid.rs`, `xdemo.rs` | Compositor and demo app (issue #113) |
| `user/src/bin/dragdemo.rs` | Drag & drop demo pair (issue #145) |
| `user/src/messenger/` (`display` module) | `os.lazy.display.v1` client/server helpers |
| `xui-app/`, `tools/xui/build.py` | Ordinary xui app on the display grant (issue #114) |

**Kernel mux** (`mux.rs`)

- Runs as the kernel task (`task::KERNEL_TASK`, `Interactive` class). Renders up
  to two task windows side by side with titles; the focused window gets a green
  border and `*`. Repaints only when `NEEDS_REDRAW` is set (output, focus, task
  death), plus incremental mouse-cursor blits; sleeps `IDLE_TICKS = 2`.
- **Boot splash** (`kernel/src/splash.rs`): on an image with a compositor
  (`xuid_demo`) the mux paints `assets/boot/splash.rgb` (the LazyOS-Night
  wallpaper at 480x270, from `tools/wallpaper/splash.py`) and a spinner
  instead of the windows until `xuid` binds; `F1` (handled in
  `input/keyboard.rs`, only while nothing is bound) swaps it for the panes
  and back. Images without a compositor keep the panes.
- `Tab` cycles focus in `task::on_key`; Ctrl-C becomes `SIGINT` for the focused
  process group. While `display::bound()`, the mux stops painting and resumes
  with a full repaint when the compositor exits without unbinding.

**Display grant** (`display.rs`, issue #113; syscall 12)

| Op | Name | ABI |
|---|---|---|
| 0 | `bind` | out: `[width, height, stride, bpp, buffer, va, size]` |
| 1 | `unbind` | - |
| 2 | `input_poll` | in: buffer + capacity; out: event count |
| 3 | `present` | packed damage `x \| y<<16 \| w<<32 \| h<<48` |
| 4-6 | - | unassigned: the shared-buffer ops moved to the `messenger` syscall (`OP_BUFFER_CREATE`/`MAP`/`CLOSE`, [ipc-core.md](ipc-core.md)); `buffer_close` still refuses the bound compositor's screen buffer with `-EBUSY` |
| 7 | `set_layout` | in: the screen buffer's byte order, `0` RGBA (the default after every bind) or `1` BGRA; owner only |
| 8 | `native_layout` | out: the order `present` copies without converting, or `-ENOENT` (a 24-bit or other mode: every present converts); owner only |

- One owner at a time; the kernel task is refused; `bind` needs `CAP_SYS_ADMIN`
  (`-EPERM` otherwise: the owner sees every pixel and keystroke); every pointer
  argument is validated (`-EFAULT`), and `input_poll` only dequeues events that
  were actually copied out; an owner re-binding gets its geometry back. On bind the kernel creates a screen-sized RGBA8 shared buffer
  via `ipc::shared` and maps it in; `present` blits a clamped damage rectangle
  to the real framebuffer (`console::with_framebuffer`). Direct scanout is not
  used because the bootloader framebuffer frames live outside the allocator's
  usable regions (zero-copy scanout is an S8 follow-up).
- **Fast present** (docs/performance-plan.md P3.2, `display/present.rs`,
  `gfx/blit.rs`). The blit clamps once and slices each source row once; no
  per-pixel bounds check. When the screen buffer is in the framebuffer's own
  byte order (op 8 says which; `xuid` then declares it with op 7 and
  composes in it, `Canvas::set_layout`) a row is one `copy_nonoverlapping`,
  the kernel's `rep movs` memcpy; any other pairing (a 24-bit BIOS mode, an
  RGBA buffer on a BGR framebuffer) is converted per pixel, so the layout is
  never a correctness question. A present is copied 128 KiB of rows per
  console-lock hold (`CHUNK_BYTES`); between chunks the lock is released
  and pending interrupts are let in, then the device bottom half and the P1
  preemption point run, exactly as a syscall's `nap` does (the #382 rule
  holds: no lock is held while interrupts are on). Every chunk re-reads the
  grant and re-validates its own rows, since the owner's other threads may
  unmap the buffer or the grant may go away meanwhile (`-EFAULT`, or the rest
  of the present is dropped). A cursor-sized present is one chunk. In the
  kernel suite, which has no scheduler, a breath only counts and runs a test
  hook (`display_fast_*` tests).
- Budgets follow the screen (docs/architecture/limits.md): the per-process
  shared-buffer allowance (`limit.shared_buffer_max`) defaults to three
  screen-sized surfaces (the screen buffer plus a double-buffered full-screen
  window), at least 16 MiB, and the per-uid kernel-memory quota to eight; the
  kernel heap (the console's pixmap lives there) grows on demand. So a
  1920x1080 or 3840x2160 mode binds like a 1280x720 one, given the RAM.
  QEMU's BIOS path still boots at 1280x720 at most: the `bootloader` crate's
  BIOS stage 2 caps the VESA mode at 1280x720 (docs/real-pc-boot-plan.md).
- **Logical cap** (`display.max=<W>x<H>`, `LAZYOS_DISPLAY_MAX`, issue #717):
  the firmware framebuffer is exposed as `min(mode, cap)` per axis, centred;
  the default cap is 1920x1080. `2560x1440` on a 1440p panel gives a
  1280x720 desktop at scale 2. Refused once a compositor holds the display.
- **Mode setting** (HiDPI, [hidpi-plan.md](../hidpi-plan.md)): `display.mode=<W>x<H>`
  in `lazyos.cfg` (`LAZYOS_DISPLAY_MODE`) makes the kernel reprogram QEMU's
  std VGA (Bochs DISPI, PCI `1234:1111`, `display/bochs.rs`) while
  `fs::init` reads the boot volume, before anything binds: the mode is
  checked against the adapter's maximum and VRAM and read back, the linear
  framebuffer (BAR0) gets its own 4 KiB-page window beside the boot
  framebuffer (`mem/fbwindow.rs`; the physical map's large pages could never
  be write-combining) with the boot's WC policy applied (`wc::apply_policy`:
  bare metal only), and the console, the grant
  geometry, the derived limits and the mouse bounds move to it
  (`display/modeset.rs`). A requested mode is the logical screen whole: the
  1920x1080 cap of `display/logical.rs` applies only to a mode firmware chose.
  A refused mode keeps the firmware's
  (`display: mode ... refused`). `display.scale=auto|1|2` pixel-doubles the
  console text (auto: 2 from 2560x1440). The compositor's UI scale is its
  own (`sys/ui/scale`, `GetOutput`; `xuid` draws its chrome, its 26 px
  Droid atlases and the cursor at it, and xui apps run at `96 * scale` DPI);
  every size and coordinate on `os.lazy.display.v1` stays physical.
- Input events (`Event`, 16 bytes) are pushed by keyboard/mouse IRQs into a
  256-entry queue and drained only by the owner; kinds are pointer move/down/up,
  key down/up with `key::*` codes for non-printables, and the wheel
  (`POINTER_WHEEL`, `a` = notches, positive scrolls up). `bound()` checks owner
  liveness (`task::live`), so no scheduler teardown hook is needed.

**Display protocol / XUI current state**

- **The wire is MIDL** (issue #287): `os.lazy.display.v1` is defined once in
  `idl/display.midl` (methods 1-24 pinned with `= N`; app-to-compositor calls
  are request/reply methods, compositor-to-app events are `oneway`; the
  `Role`/`Change` enums, `SurfaceRow` and `Array<SurfaceRow>` for
  `ListSurfaces`). `xuid`, the `user` client library (`display::wire`), the
  demo apps and `xui-app` all use the generated `messenger-generated` stubs; no
  hand-written method or field ids remain. Field ids are positional, so the
  numbering changed from the pre-MIDL protocol (all peers ship together), the
  interface id is the generated hash of the name, and the structured error
  is the standard error field generated by `midlc` (id 15). The event
  endpoint and the surface buffer are parameters (`events:
  Channel<os.lazy.display.v1>`, `pixels: Buffer`): `HANDLE`/`BUFFER` fields
  that index the parcel's object list (messenger.md sections 1 and 4).
- `xuid` binds the grant and implements `os.lazy.display.v1` over Messenger:
  clients attach a shared surface buffer and an event endpoint, the compositor
  composites and routes input, `xdemo` is the smallest client.
- `xui-app/` (issue #114) runs an ordinary `xui-core` + `xui-canvas` app on
  LazyOS for milestones M0-M2. It is built by `tools/xui/build.py` for
  `x86_64-unknown-linux-musl` and embedded as `/system/bin/xapp` when `LAZYOS_XUID=1`
  and `LAZYOS_XUI_APP=<path>` are set; the kernel then boots it *instead of*
  the `xuid` + `xdemo` session, because the app owns the display grant itself
  (`bind`/`present`/`input_poll`) and paints full-screen. Default
  `LAZYOS_XUID=1` is unchanged.
- **Client mode** (issue #168) adds `xui-client`
  (`xui-app/src/bin/client.rs`): with `LAZYOS_XUI_CLIENT=1` as well, the
  kernel boots `xuid` *and* the app, which never binds the grant.
  `LazyOSBackend::new_client` resolves `os.lazy.display.v1` over the raw
  syscall-5 shim, creates a surface, attaches two display shared buffers
  (`buffer_create`) as buffer slots, presents per-node damage through the
  pipelined `Present` (see below), and consumes `POINTER_*`, `KEY_*`,
  `WINDOW_CLOSE` and frame events from its event endpoint. The
  WM (drag, minimize, close) runs in `xuid` and works on the app
  window; the session is scripted in
  `tools/screenshot/examples/xui_client.json` and captured by the workflow.
  Several apps can share one `xuid` session (issues #215/#216): `sysmon`,
  `fabricmon` and `counter` call `LazyOSBackend::connect` (`xui-app/src/launch.rs`),
  which is client mode with `--client` and otherwise tries the grant and falls
  back to client mode when `xuid` holds it. Since F5 (issue #509) the desktop
  apps are core packages (`xui-app/packages/<short>/`, built into
  `/system/packages/os.lazy.<short>.lzp`), which `pkgd` installs into `/apps`
  at boot; `init` lists them in `ListApps` (origin, category, hidden for the
  caller, icon) and launches them from there, `autostart` ones at login, with
  the manifest's `argv` (`[PATH, --client, ...]`) under the Linux personality
  (`spawnv`, `kernel/src/process/spawnv.rs`) and their `app:<system_name>`
  label. Devices, the Installer and LazyShell stay unlabelled
  programs in `/system/bin`, and the Terminal is a core package of its own class
  (`os.lazy.terminal`, a developer tool that is the user's shell, label
  `tool:os.lazy.terminal`, `docs/devtool-packages-plan.md` section 10); the LazyRAD IDE is a core package too
  (`os.lazy.lazyrad`, `LAZYOS_LAZYRAD=1` images). `LAZYOS_XUI_APPS` narrows which apps are built in.
  The whole recipe is the single
  `LAZYOS_DESKTOP=1` switch (issue #217), which also drops the demo/evidence
  programs. The **Terminal** (`xui-term`) is a client
  that spawns BusyBox `sh` as a real child over a pipe pair and parses its
  output (CR/LF/BS and the CSI sequences its line editor emits) into a character
  grid (issue #254). There is no controlling tty yet, so it is a pipe-pair
  terminal rather than a kernel pty. Window placement (issue #250) tiles new
  windows in the first free grid cell of the work area (the screen minus the
  shell's taskbar, see `SetWorkArea`) and cascades with wraparound once it is
  full, so every window keeps at least its title bar visible; the LazyShell
  taskbar and Alt+Tab switch between them.
  The two early pointer-payload gaps are closed (issue #287): `PointerDown` and
  `PointerUp` carry the button id, and `PointerMove` is surface-relative like the
  presses (relative to the focused surface, negative or oversized while a
  press-and-drag leaves it), so the client backend needs no origin recovery.
- **Mouse wheel.** `kernel/src/input/mouse.rs` runs the IntelliMouse handshake
  at boot (sample rate 200, 100, 80, then *get id*; id 3 means a wheel), and
  from then on reads 4-byte packets whose last byte is a signed count, positive
  toward the user. The driver negates it, so the display event is **up-positive**
  like the protocol below, and queues one `POINTER_WHEEL` record per packet that
  rolled the wheel. A mouse that ignores the handshake keeps 3-byte packets and
  never produces the event. `xuid` forwards it as the one-way `PointerWheel(x,
  y, delta)` (method 31) to **what is under the pointer**, not the focused
  window: a shell panel, else the topmost window when the pointer is over its
  content (a title bar, a border or a drag swallows it; it never falls through
  to a window below), else the shell's desktop (`xuid/wheel.rs`,
  `XUID:WHEEL:PASS`). `xui-app` turns it into `Event::MouseWheel` for the widget under
  the pointer, one notch being `120` (Windows' `WHEEL_DELTA`, which xui's
  widgets and `xui-litehtml` expect). Horizontal wheels are not reported.
- **Pointer from `inputd`** ([../usb-hid-plan.md](../usb-hid-plan.md), P0-P2).
  Each PS/2 packet is also published on the raw input bus by
  `kernel/src/input/mouse_tap.rs` (`device::PS2_MOUSE`; screen-oriented
  `REL_MOTION`, `BUTTON` edges, an up-positive `SCROLL`), and `inputd` keeps
  the one cursor every pointing device moves (`inputmap::Pointer`). It reports
  `PointerEvent` (absolute position, button mask, wheel) on
  `os.lazy.input.shell.v1`, but only to a compositor whose `SetBounds` or
  `GetPointer` succeeded. `xuid` makes both calls when it attaches
  (`xuid/inputlink.rs`) and turns each event into its usual internal
  move / wheel / press / release (`xuid/pointer_feed.rs`, boot self-test
  `XUID:POINTER:PASS`), so hit-testing, drags and the `display.v1` events
  below are unchanged. Queued events are coalesced first (P3.4): a state
  that only moved the pointer, with no button edge and no wheel, is dropped
  when the next one holds the same buttons, so a backlog costs one repaint
  and a press or release always happens where it happened. While attached it drops the pointer records of the
  display stream described above and keeps only its keys; if `inputd` dies it
  releases the buttons it held, uses the display stream again, and takes the
  pointer back once `inputd` is restarted (`xuid: pointer from inputd` /
  `xuid: pointer back on the kernel stream`; session
  `tools/screenshot/examples/xuid_pointer_restart.json`). The added hop costs
  at most one `inputd` bus poll (2 ticks) over the direct path.
- **Keyboard focus routing** (issue #151) is mode-independent: a pointer press
  on a focus stop moves the backend focus, `SetFocus`/`KillFocus` reach the
  widgets, and `KeyDown`/`KeyUp`/`Char` target the focused node, not the node
  under the pointer. `Tab` cycles focus when the app owns the display;
  in client mode `xuid` used to reserve `Tab`, so `PageDown`/`PageUp` cycled
  instead; `Tab` now reaches the client (see *Key codes clients receive*), and
  the compositor takes only Alt+Tab, Ctrl+Tab (cycle windows) and an unfocused
  Tab.
- **Keys now have their own interface.** Windowed clients get keystrokes from
  `inputd` (`os.lazy.input.v1`, `idl/input.midl`, [../input-plan.md](../input-plan.md)):
  they `Open` a session for a surface they created and receive `KeyEvent`
  (physical HID `code`, `sym`, modifier bits, `Down`/`Up`/`Repeat`) and
  `TextInput` directly from `inputd`, only while focused. `xuid` is the shell
  client of `inputd` (`os.lazy.input.shell.v1`: it registers each surface's
  creator and reports focus, with the one-way `NoteSurface`, `ForgetSurface`
  and `NoteFocus` so its loop never waits on `inputd`; one endpoint keeps them
  ordered before the client's `Open`) and stops carrying keystrokes for a surface once
  `inputd` reports a session for it (`SessionOpened`). The frozen
  `KeyDown`/`KeyUp` below are still synthesised, from the kernel's legacy
  stream, for surfaces without a session (native demo clients, images without
  `inputd`).
- **Key codes clients receive** (`KeyDown(key)` / `KeyUp(key)`, method 8/9 of
  `os.lazy.display.v1`). `key` is a `u32`: the **code** in the low 24 bits
  (`key & 0x00FF_FFFF`) plus **modifier bits** in bits 24-27, added by `xuid`
  from the modifiers it tracks. Modifier keys themselves are never forwarded.
  A client that ignores the modifier bits still sees the codes it always did
  (only Ctrl/Alt chords and Shift+non-printable differ). Held keys repeat as
  repeated `KeyDown` with no `KeyUp` (PS/2 typematic).

  | Code | Key |
  |---|---|
  | `0x20`-`0x7E`, `0xA0`-`0xFF` | printable character, layout and Shift applied (`'A'`, `'!'`, `'e'`-acute) |
  | 8 / 9 / 13 / 27 / 32 | Backspace / Tab / Enter (also keypad Enter) / Escape / Space |
  | `0x100` `0x101` `0x102` `0x103` | Left, Right, Up, Down |
  | `0x104` `0x105` | PageUp, PageDown |
  | `0x106` `0x107` | Home, End |
  | `0x10C` `0x10D` | Delete, Insert |
  | `0x110` + (n-1) | F1..F12 (`0x110`..`0x11B`; F4 is `0x113`) |
  | (`0x108`-`0x10B`) | Shift/Ctrl/Alt/Super: compositor-only, never sent to clients |

  | Bit | Mask | Meaning |
  |---|---|---|
  | 24 | `0x0100_0000` | Shift held |
  | 25 | `0x0200_0000` | Ctrl held |
  | 26 | `0x0400_0000` | Alt held |
  | 27 | `0x0800_0000` | Super held |

  Rules: (1) Shift is set for every non-printable code (arrows, Home, F-keys,
  Enter, Tab, Delete...) and omitted for a printable character because its
  case/symbol already reflects Shift, **unless Ctrl or Alt is also held**.
  (2) **Ctrl+letter is the lowercase letter plus the Ctrl bit** (`'c'|CTRL`),
  never a C0 control code, so Ctrl+H/I/M are distinct from Backspace/Tab/Enter
  (which are `8`/`9`/`13`, with the Ctrl bit if Ctrl is held: Ctrl+Backspace is
  `8|CTRL`). Ctrl+Shift+Z is `'z'|CTRL|SHIFT`. Letters use the *physical* key
  under the active layout (AZERTY: the key labelled `a` gives `'a'`). Ctrl with
  digits/symbols is the character plus the Ctrl bit. (3) Alt+letter is the
  letter plus the Alt bit. (4) F-keys, Delete and Insert are compositor-bound
  only; with no compositor they are dropped (the kernel terminal never sees
  them). (5) A client wanting the character for text input uses
  `code` when `is_printable(code)` and no Ctrl/Alt bit is set; `Enter`/`Tab`/
  `Backspace` are text characters `
`/`	`/`` by convention. Keys the
  compositor keeps: Alt+Tab, Ctrl+Tab (cycle windows; a plain Tab now goes to
  the focused client), Ctrl+Esc/Super (start menu, sent to the shell), Alt+F4
  (close window), Escape while Alt+Tab, a drag or a resize is active. `user::messenger::display::key`
  mirrors every constant plus `with_modifiers`/`CODE_MASK`.
- Issue #153 adds the first windowed system-state viewers on that backend:
  `sysmon` renders the syscall-14 snapshot (frame/slab/heap gauges, uptime, the
  task table) on its Overview tab and, on its Services tab (issue #489), the
  services `init` supervises with `healthd`'s health for each, and `fabricmon` renders the syscall-5 fabric (registry names with
  owners/interfaces, topics-broker counts, buffers/handles, per-task
  usage). Each is one owner-drawn node with a one-second `ui` timer and `r`/`q`
  keys (`sysmon` adds `o`/`s` and clickable tabs), prints `SYSMON:*`/`FABMON:*` serial markers, and is captured in
  `.github/workflows/xui.yml` as the display owner in turn (both over the
  `LAZYOS_SERVICES=1` session, so the registry, broker and supervisor are
  live).
- Window management (issue #143) lives in `xuid`: the `surfaces` vector is the
  z-order (tail paints last), a title-bar press drags the window (which may hang
  off the left, right and bottom edges, keeping `TITLE_REACHABLE_W` of its
  title bar on screen), and the title bar carries close/minimize buttons.
  `xuid` paints no taskbar, clock or menu of its own (issue #157): those are
  LazyShell's panels (see *LazyShell* below). Minimized surfaces are hidden and
  restored from the shell's taskbar (`ActivateSurface`) or from Alt+Tab, which
  lists them too, so they stay reachable with no shell; `Tab` cycles focus
  skipping minimized ones. The close button sends the client a one-way
  `WindowClose` (method 10) event, which `xdemo` treats as "exit". Only
  `Commit` uses per-surface damage; WM changes repaint what they touch (a
  drag repaints the union of the old/new window rectangles; a focus change by
  click, Ctrl+Tab, Alt+Tab or the taskbar repaints the raised window whole
  only when another window overlapped it or it was minimized, else its frame
  (title bar and border lines), plus the frame of the window that lost
  focus, and a click on the focused top window nothing, P3.5; each Alt+Tab
  press, commit and Escape repaints the old and new panel rectangles; a
  retitle repaints the title bar, and the panel while it is open). The boot
  self-test `XUID:PARTIAL:PASS` (`scene::selftest_partial_repaint`) checks
  these partial repaints against a full composition at scale 1 and 2. Within the
  damage, repaint paints each layer only where no opaque layer above it (window,
  panel, Alt+Tab panel) lies, so hidden windows cost nothing (#360).
- **Input during animations.** The minimize/restore/maximize/open zooms
  (`xuid/anim.rs`) are a short blocking loop of frames, paced by time: each
  phase takes 100 ms for the leading outline (the two trailing ones lag
  10 ms each), frames are slotted at 60 Hz with nanosecond sleeps
  (`sys::sleep_until_ns`), and a frame that overruns its slot makes the next
  one further along rather than the animation longer. Each frame reads the
  pending input itself (the kernel display queue, and `inputd`'s
  `PointerEvent`s while it owns the pointer) into a preallocated queue on the
  `Compositor` (`xuid/held.rs`): nothing is dropped or reordered, the main loop
  handles the held events before any newer input, and the frame draws the
  cursor, above the wireframe, at the newest pointer position, so the pointer
  never freezes. Boot self-test `XUID:HELD:PASS`.
- **The cursor is an overlay** (P3.1, `xuid/cursor.rs`). The screen buffer
  holds the composed scene with the sprite stamped on it, and `xuid` keeps
  the scene pixels under the sprite (save-under). A pointer move restores
  the old sprite rectangle, saves and stamps the new one and presents the
  two (one present when they overlap): nothing is recomposed, whatever the
  distance moved. Everything that writes the screen buffer (`repaint`, the
  zoom frames, the resize wireframe) lifts the sprite first and stamps it
  after, which keeps the saved pixels exact. Boot self-test
  `XUID:CURSOR:PASS`.
- **The cursor sprite** ([`cursor-plan.md`](../cursor-plan.md)). The pointer
  is an antialiased vector drawing (`libs/cursorgfx`: polygons on a 32x32
  design grid, 4x4 subsamples per pixel, premultiplied ARGB), rendered at
  `sys/ui/cursor/size` (16, 24, 32 or 48 design pixels) times the UI scale,
  so a 2x desktop gets a real 32 to 96 pixel drawing and never doubled
  blocks. `CursorOverlay` caches the rendered sprites per shape (and per busy
  frame), sizes the save-under buffer from `cursorgfx::max_extent`, and blits
  with `Canvas::blit_premultiplied`; a sprite rectangle is placed by the
  sprite's hotspot (the arrow's tip, the hand's fingertip, the centre of
  the others). A size change re-renders and re-stamps the cursor without a
  repaint of the scene.
  - **Shapes**: `Default`, `Busy`, `Text`, `Hand`, `ResizeH`, `ResizeV`,
    `ResizeNwse`, `ResizeNesw`. The effective shape is resolved on every
    pointer move (`xuid/cursor_shape.rs`): a resize in progress shows the
    grabbed edges' shape; a window or drag-and-drop move, the title bar and
    anything else show the arrow; over a resizable window's border (`hit_edges`,
    also on a plain move) the matching resize shape; otherwise the surface
    under the pointer (panel, topmost window content, desktop) decides with
    the shape its owner set. The busy spinner advances a frame every 100 ms
    from the main loop's idle wake, only while the effective shape is busy.
  - **Cursor themes** ([`cursor-editor-plan.md`](../cursor-editor-plan.md)):
    the shapes can be replaced by a `.lcur` theme (`cursorgfx::format`),
    stored as text in the confd key `ui/cursor/theme` (the user's
    `user/<uid>/ui/...` copy shadows `sys/ui/cursor/theme`; at most confd's
    4 KiB value; empty means built-in). `themefeed.rs` reads it with the other
    `ui` keys and `Compositor::apply_cursor_theme` parses it (a file that does
    not parse is refused whole: `XUID:CURSOR:THEME:REFUSED line=N ...`, the
    old look stays), swaps it into the overlay (lift, clear the sprite cache,
    stamp; no scene repaint) and traces `XUID:CURSOR:THEME:APPLIED name=...`.
    A slot a theme leaves out keeps the built-in drawing; a theme's drawing is
    static, so a custom Busy does not tick. Cursor Studio (`cursored`, core
    package `os.lazy.cursored`) edits and applies themes.
  - **`SetCursor`** (`os.lazy.display.cursor.v1`, `idl/display_cursor.midl`,
    method 1): `surface`, `shape`. A separate interface rather than a method
    of `display.v1`, because it is also the *ACL scope* the parcel travels on
    (the kernel's label rules decide whether a package may change the pointer;
    listed in a manifest's `interfaces`, never implied by `display.v1`). It is
    served on the display endpoint, and the name `os.lazy.display.cursor.v1`
    resolves to the same endpoint for scripts. `xuid` refuses an unknown
    surface (`ENOENT`), a sender that does not own it (`EACCES`) and an
    unknown shape (`EINVAL`) (`xuid/cursor_request.rs`, boot self-test
    `XUID:CURSORREQ:PASS`). Clients: `user::messenger::display::Client::set_cursor`
    and `xui_app::display::Client::set_cursor`; `LazyOSBackend` sends a node's
    `Backend::set_cursor` request after pointer moves, only when it changed,
    and stops after a refusal. An app shows the busy pointer with
    `xui_app::cursor::set_busy(backend, window, true)`.

**Resize and maximize**

A window is fixed-size until its client calls `SetSizeHints` (method 32). That
call declares content-size bounds (clamped to the compositor's minimums and the
screen; a `max` of 0 means the screen) and is refused for anyone but the
creator (`EACCES`), an unknown surface (`ENOENT`) or a min above its max
(`EINVAL`). A resizable window gets a third title-bar button (maximize /
restore, between close and minimize) and interactive resize edges.

- **Edges.** `xuid/geometry.rs` hit-tests the frame: a 4 px grip (2 px outside,
  4 px inside) on each side, widened to 14 px at the corners; the title bar's
  body stays a move handle and the button group is excluded. The pure rules
  (hit-testing, resize clamping, off-screen reachability, the maximized
  rectangle, size-hint validation) are self-tested at boot as
  `XUID:GEOM:PASS`.
- **Outline resize.** A press on an edge consumes the press and starts a
  `ResizeDrag`; moving the pointer composes the old and new outline rectangles
  and draws a wireframe (`xuid/anim.rs::outline`) without re-rendering the
  window. The live outline is part of the scene: `compose` XORs it onto every
  repaint inside it, so a client redrawing under it (a blinking caret) does
  not erase it. On release the new geometry is adopted and the client gets a one-way
  `Configure(width, height, Normal)` (method 33) plus a shell `Resized` event.
  `Escape` cancels and erases the outline; a destroyed surface clears the drag.
  Resize and title-bar drag are mutually exclusive and neither starts during a
  drag & drop or Alt+Tab.
- **Buffer decoupling.** A `Mapping` records the content size it was attached
  for and `Surface` mirrors it in `buf_w`/`buf_h`. `draw_surface` blits the
  buffer at that size (cropped to the content) and fills the uncovered strip
  with the window background, so the window may be resized before the client
  attaches the new buffer without a stride-mismatched read. `try_attach`
  accepts a buffer of at least `width * height * 4` bytes for the current
  size: a stale smaller buffer fails with `EINVAL`, while a stale larger one
  (attached while a shrink was in flight) is accepted and drawn at the current
  stride, one wrong frame, until the client handles its `Configure` and
  attaches again.
- **Maximize.** The maximize button or a double-click on the title bar toggles
  between the work area and the saved normal rectangle, using the same
  wireframe zoom as minimize; the client is told with `Configure(.., Maximized)`
  and a shell `Maximized`/`Unmaximized` event. A maximized window has no resize
  edges and does not move on a title drag, and it stays maximized across
  minimize/restore. When the shell sets a new work area or goes away (the work
  area returns to the whole screen), `reflow_maximized` re-fits every
  maximized window to it.
- **Client-requested size (`RequestSize`, method 34).** A surface that declared
  `SetSizeHints` (and is not maximized/minimized) may ask for a content size;
  `xuid` keeps the top-left corner, clamps to the hints and the screen, and
  replies with `Configure` carrying the applied size (even if unchanged). Used
  by the `sysmon`/`fabricmon` compact toggle; see `docs/window-resize-plan.md`.
- **Dead clients (`Ping`, method 35).** A client that is killed or crashes never calls
  `DestroySurface`. About once a second `xuid` sends every surface a one-way
  `Ping` on its event endpoint; a send that fails with `EPIPE` means the peer
  is gone, so `xuid` removes the surface exactly as `DestroySurface` would
  (`forget_surface`: shell `Destroyed`, focus, drag and Alt+Tab state, closed
  endpoint, released buffers) and repaints once (`reap.rs`, serial marker
  `XUID:REAP:SURFACE:<id>`). Clients ignore the event. Boot self-test
  `XUID:REAP:PASS`; session `tools/screenshot/examples/xui_reap.json` (needs a
  BusyBox image: `LAZYOS_DESKTOP=1 LAZYOS_XUI_AUTOSTART=term`; `init` restarts the
  killed Counter, so the window that reappears is a new surface).
- **Off-screen movement.** A title drag clamps the origin so at least
  `TITLE_REACHABLE_W` pixels of the title bar stay on screen horizontally and
  the title bar never goes above the work-area top or below its bottom; the
  body may hang off the left, right and bottom. Damage rectangles are
  intersected with the screen before composing or presenting, and the minimize
  animation's small rectangle is clamped on screen.

**Drag & drop (issue #145)**

`os.lazy.display.v1` gains additive methods (11–17) that move a typed payload
between surfaces through the compositor, while `clipboardd` stays the data
broker. The wire reuses the clipboard's offer/token model, so the
compositor never sees payload bytes (field names below are the IDL parameters):

| # | Method | Direction | Fields |
|---|---|---|---|
| 11 | `DragStart` | app → compositor | `surface`, `token`, `mime` |
| 12 | `DragCancel` | app → compositor | `surface` |
| 13 | `DragEnter` | compositor → app | `x`/`y` = surface-local, `mime` |
| 14 | `DragOver` | compositor → app | `x`/`y` = surface-local |
| 15 | `DragLeave` | compositor → app | – |
| 16 | `Drop` | compositor → app | `x`/`y` = surface-local, `token`, `mime` |
| 17 | `DragEnded` | compositor → source | `dropped` (bool) |

- The source offers the payload to `clipboardd` first (`Offer`/`write` scope)
  and calls `DragStart` with the returned token while a pointer button is held.
  The compositor only accepts it from the task that created the surface
  (`CreateSurface`'s sender), one drag at a time.
- While the drag is live `xuid` owns the pointer: it hit-tests the topmost
  surface under it (the source is never a target), sends
  `DragEnter`/`DragLeave`/`DragOver` to that surface, frames it in the drag
  accent colour, and draws a payload-label ghost at the cursor. The source
  receives no pointer moves between `DragStart` and `DragEnded`.
- Releasing over another surface sends `Drop` with the token; the target
  pastes through `clipboardd` with its own credentials, so the service's
  session scope still decides whether the transfer happens — a cross-session
  drop is refused (`-EACCES`) and audited like any other paste. Releasing over
  the source or the desktop, pressing `Escape`, calling `DragCancel`, or
  destroying the source/target surface sends `DragLeave` plus a cancelled
  `DragEnded(0)`.
- `dragdemo` (`/system/bin/dragdemo`) is the evidence pair. The kernel boots it in the
  `LAZYOS_XUID=1` path; with no manifest argument it is a launcher and starts a
  `source` and a `target` child (one clipboard session). It logs
  `DND:START:PASS`, `DND:DROP:PASS`, `DND:CANCEL:PASS` and `DND:DENIED:PASS`
  (the target re-tries its dropped token from another session and expects the
  clipboard's refusal).

xui apps reach the protocol through the LazyOS backend
(`xui-app/src/backend/dnd.rs`, [`xui-archiver.md`](../xui-archiver.md)): an
app registers `on_drag_gesture` (asked what a press-and-drag of more than 6
design pixels on a widget carries; the backend offers it to `clipboardd` and
calls `DragStart`) and `on_drag_event` (enter, over, leave, a drop with its
token already pasted, and the source's `Ended`). Files and the Archiver
exchange `text/uri-list` payloads this way.

**Shell protocol (issue #167, S5.0)**

LazyShell (S5) is an ordinary `os.lazy.display.v1` client, so `xuid` grows an
set of methods and one-way events; unknown fields and methods are ignored by
older peers, and the no-shell sessions above are unchanged.

| # | Method | Direction | Fields |
|---|---|---|---|
| 18 | `ListSurfaces` | shell → compositor | reply: `surfaces`, an `Array<SurfaceRow>` (`id`, `title`, `x`/`y`/`w`/`h`, `minimized`, `focused`, `role`: 0 window, 1 desktop, 2 panel), desktop first, panels last |
| 19 | `GetWorkArea` | shell → compositor | reply: `x`/`y`/`w`/`h` available to windows |
| 20 | `Subscribe` | shell → compositor | `subscriber_role` string + transferred event endpoint |
| 21 | `GetTheme` | shell or app → compositor | reply: `title_bg_active`, `title_bg_inactive`, `border`, `taskbar`, `text` (ink on the inactive title) as `0xRRGGBB`, `mode` (`dark`/`light`) and `accent`; xui apps map the last two onto their widget theme |
| 22 | `SurfaceChanged` | compositor → shell | `surface`, `kind` (`Change`: created/destroyed/moved/minimized/restored/title), geometry + flags, `role`, optional `title` on create |
| 23 | `FocusChanged` | compositor → shell | `surface` (optional; absent = none) |
| 24 | `StartMenu` | compositor → shell | – (the Ctrl+Esc/Super hotkey fired) |
| 36 | `PlaceSurface` | panel creator → compositor | `surface`, `x`/`y` (clamped on screen) |
| 37 | `ActivateSurface` | shell → compositor | `surface`: restore (zoom), raise, focus |
| 38 | `MinimizeSurface` | shell → compositor | `surface`: like its minimize button |
| 39 | `SetWorkArea` | shell → compositor | `x`/`y`/`w`/`h`, clipped to the screen; empty is `EINVAL` |
| 40 | `SetIconGeometry` | shell → compositor | `surface`, `x`/`y`/`w`/`h`: its taskbar entry, the minimize/restore zoom target |
| 41 | `HintLaunchOrigin` | shell → compositor | `x`/`y`/`w`/`h`: the next window any task opens within 2 s zooms from it |
| 42 | `Dismiss` | compositor → shell | – (a press landed outside every panel) |
| 49 | `ActivateApp` | shell → compositor | `label`, `session` (what the kernel stamped on the app's `CreateSurface` and on its notification calls): restore, raise and focus every window of that app, the one that was topmost staying topmost; `EINVAL` for label 0, `ENOENT` for none. A click on a toast of the app (`os.lazy.notify.events.v1` `Activated`) |

- **Roles.** `CreateSurface` gains a `role` (`0` window, the default when
  absent; `1` desktop; `2` panel, issue #157). A desktop surface paints at the
  bottom of the z-order — above the background colour, below every window —
  with no chrome, no Alt+Tab entry, and it never takes focus. Creating a new
  desktop replaces the previous one. A panel (the shell's taskbar, start menu)
  is chromeless and painted above every window, below the Alt+Tab overlay, the
  drag ghost and the cursor; panels stack in creation order, open at `(0, 0)`
  and are moved with `PlaceSurface` (creator only). Panels are never focused,
  never in Alt+Tab and not registered with `inputd` for keys; at most 16 exist
  (`EBUSY`).
- **Pointer on the shell's layers** (`xuid/layers.rs`). A panel or the
  desktop (where no window covers it) gets the pointer events while the
  pointer is over it, hover moves included; when the pointer leaves it gets one
  last `PointerMove(-1, -1)` so hover clears. A press on one grabs the pointer
  to it until every button is released. A press on a panel never changes
  window focus; any other press sends the shell `Dismiss`, so it closes its
  popups.
- **Authorization** (issues #157, #447, #623). `Subscribe("shell")` is accepted
  from a system service holding `CAP_SETUID` (never by uid), or from a task whose kernel-stamped
  `cred.session` is non-zero and is the session that owns the display: the
  first one accepted as the shell, recorded then. Before any session owns it,
  an unprivileged claim is only taken while no live shell holds the role. A
  shell from the owning session replaces the previous one (a restarted
  LazyShell). Any other role is a separate observer slot (same events) that
  needs `CAP_SETUID` and never displaces the shell. Desktop and panel
  `CreateSurface`, `ListSurfaces` and methods 37-41 are shell-only (the task
  holding the subscription, or a privileged one); anyone else gets `-EACCES`
  (a transferred handle is closed). The pure rules are boot-tested
  (`XUID:SHELLCALLS:PASS`).
- **The trusted prompt** (issue #625, [accounts-plan.md](../accounts-plan.md)
  U2 and section 3.1; `user/src/bin/xuid/prompt*.rs`). `xuid` serves
  `os.lazy.display.prompt.v1` to `elevd` alone: a panel drawn on a dimmed
  overlay above every client, which no client can draw over, read or
  capture, asking an administrator's name and password for one `elevd`
  request. Its keys come from `inputd` to a surface of the compositor's own;
  the prompt opens only once `inputd` has confirmed that surface has the
  keyboard (otherwise `EAGAIN`, `XUID:PROMPT:REFUSED`), so no window can
  read the password.
- **When the shell goes away.** The shell and observer endpoints are pinged
  with the surfaces about once a second; a dead (`EPIPE`) or replaced-by-another
  task shell is dropped, the work area returns to the whole screen and
  maximized windows are re-fitted. Its desktop and panels are reaped like any
  dead client's surfaces; every window stays. With no shell `xuid` paints the
  background and the windows, `Ctrl+Esc`/`Super` do nothing, and Alt+Tab
  still reaches every window (minimized ones included, restored on commit).
- **Window management for the taskbar.** `ActivateSurface` restores (with the
  zoom), raises and focuses a window; `MinimizeSurface` is the minimize button;
  both refuse a desktop or panel (`EINVAL`). `SetIconGeometry` records the
  window's taskbar entry: minimize, restore and the open zoom fly to and from
  it, or to a small rectangle at the bottom-left without one.
  `HintLaunchOrigin` is a global open-origin hint for the next window any task
  creates within two seconds (the menu row or icon that launched it); a task's
  own `HintOpenOrigin` wins over it.
- **Global hotkeys** are modifier-aware and compositor-owned: the kernel
  forwards Shift/Ctrl/Alt/Super press/release plus F-keys to the bound
  compositor (`display::key` 0x108-0x10B, 0x113), and `xuid` consumes them.
  `Alt+Tab` opens a centered window-title overlay, repeated Tab cycles the
  selection, releasing Alt restores/raises/focuses the selection and emits
  `FocusChanged`; `Ctrl+Esc` and `Super` send `StartMenu`; `Alt+F4` sends
  `WindowClose` to the focused surface exactly like its `X` button; `Escape`
  still cancels a drag & drop.
- The desktop context menu, taskbar and clock that `xuid` used to paint
  (issues #323, #370) moved to LazyShell (issue #157, `xui-app`), which builds
  them from these calls.
- `shellprobe` (`/system/bin/shellprobe`) is the evidence client. It claims the display
  for its session, registers as the `"shell"` subscriber, creates a full-screen
  desktop, reads back `ListSurfaces`/`GetWorkArea`/`GetTheme`, creates one
  window, and logs `SHELLPROBE:DESKTOP:PASS`, `SHELLPROBE:LIST:PASS`,
  `SHELLPROBE:FOCUS:PASS` (first `FocusChanged`) and `SHELLPROBE:HOTKEY:PASS`
  (first `StartMenu`). The LazyShell calls (`shellprobe/checks.rs`):
  `SHELLPROBE:PANEL:PASS` (a panel placed top-right, clamped on screen, listed
  last), `SHELLPROBE:WORKAREA:PASS` (`SetWorkArea` round-trip, empty refused),
  `SHELLPROBE:WM:PASS` (icon geometry, minimize, activate, launch hint, and the
  wrong-role/unknown-id errors) and `SHELLPROBE:EVICT:PASS` (a privileged
  child subscribing as an observer leaves the shell's work area and event
  channel intact). An unprivileged child in another session
  (`/system/bin/shellprobe denied <panel>`) must be refused the shell role, an observer
  slot, a desktop and the list (`SHELLPROBE:DENIED:PASS`), and a panel, every
  shell-only call and moving the probe's panel (`SHELLPROBE:SHELLONLY:PASS`).
  The probe also logs the pointer events its desktop and panel receive
  (`SHELLPROBE:DESKTOP:DOWN|UP|LEAVE|WHEEL`, `SHELLPROBE:PANELPTR:*`) and each
  `SHELLPROBE:DISMISS`. It boots only with `LAZYOS_XUID=1` plus the
  `LAZYOS_SHELLPROBE=1` demo hook, so the default compositor sessions keep
  their window layout.

**Invariants.** Mux is always the fallback: no compositor state is required to
paint. The screen buffer handoff app-to-compositor is zero-copy (shared
buffers); only the final composite is a memcpy per damage rectangle. Input
events go only to the bound compositor; `push_event` drops the oldest event when
the queue is full and is IRQ-safe (leaf lock). The shell is a pure observer of
the surface table: the desktop role and `Subscribe` never hand the shell
compositor state, and a shell that exits leaves the fallback compositor usable.

**Status.** Working: demo mux, display grant, xuid + xdemo in headless captures
(`LAZYOS_XUID=1`), xuid window management (drag, z-order, buttons,
focus cycling; `XUID:WM:PASS`), compositor-mediated drag & drop with a
clipboard-token transfer (`dragdemo`; `DND:*:PASS`), the shell protocol
(desktop role, surface list/work-area/theme read-backs, shell events, global
Alt+Tab/Ctrl+Esc/Alt+F4 hotkeys; `SHELLPROBE:*:PASS`), the xui app milestones
M0-M2 (`XUIAPP:*:PASS`), the sysmon/fabricmon viewers (`SYSMON:*`/`FABMON:*`
markers, screenshots in the `xui-app` workflow), compositor client mode
(`xui-client` inside a `xuid` window; `XUIAPP:CLIENT:PASS`, `XUIAPP:KEY:PASS`,
`XUIAPP:CLOSE:PASS`) and keyboard focus routing (click-focus, Tab /
PageDown cycling, keys to the focused widget). Open: zero-copy scanout,
userspace XUI toolkit,
multi-session compositors, drag targets that can refuse a drop before release.

**Pipelined present (issue #361)**

Methods 25-28 add a tear-free, paced alternative to the blocking `Commit`
(which keeps working unchanged). A surface has up to four buffer slots:
`AttachBufferSlot(surface, slot)` (25) registers one (`EBUSY` if it is the
current slot); the one-way `Present(surface, slot, seq, damage)` (26) makes a
slot current and composites the clipped damage (empty or more than 16 rects =
whole surface). The compositor only reads the current slot, so the others are
safe to draw into. After compositing it sends `BufferRelease(surface, slot)`
(27) for the slot it just stopped reading, then `FrameDone(surface, seq)` (28),
on the surface's event endpoint; a refused present still gets its `FrameDone`,
and a present from a non-owner is dropped. The rules live in
`libs/surfbuf` (`SlotTable` for the compositor, `Swapchain` for the client),
exercised by `display_slots_*` in the kernel suite; `xdemo` is the reference
double-buffered client. The legacy `AttachBuffer` is "slot 0, current at once".

Every `xui-app` window presents this way (issue #372,
`xui-app/src/client_window/slots.rs`): two slots, a frame drawn only while
one is free (so the compositor's `BufferRelease` paces repaints and the app
never blocks on a reply), and a slot reallocated at the window size when it
is next drawn after a `Configure`. The backend repaints only the window's
accumulated damage rectangle (issue #487): it clears it, runs just the
painters of nodes within two pixels of it, unclipped (a `SkiaCanvas` clip
trims shapes before stroking them, which would draw borders along the damage
edge), and copies only that rectangle into the window's composed frame. Each
slot tracks which of its pixels are older than that frame, so filling a slot
copies the damage of the frame it missed as well as the current one. A new window, a resize and a
theme change damage the whole window. `dragdemo` and `shellprobe` stay on
`AttachBuffer`/`Commit`: `dragdemo` redraws only on a drop, and `shellprobe`
is what exercises the legacy path.

Between passes an `xui-app` client parks once on every window's event and
input-session endpoint (its thread's kernel wait set, `xui_app::park`, from
`xui-app/src/backend/event_loop.rs` `park_client`) until a message arrives or its next timer is due, instead of a
one-tick receive per window (docs/performance-plan.md P3.8). Timers run on the
monotonic nanosecond clock (the wait set's deadline), so a 16 ms timer fires every
16 ms, not at the tick after it, and keeps its cadence without bursting after
a stall. `LazyOSBackend::watch_fd` adds one Linux descriptor to the park
(a descriptor item); the shell's `os.lazy.shell` endpoint, its compositor link and topic
doorbells (`fabric::Follow::bell`) are followed through the app's own event
endpoints, and the primary window hears a wake as a `Timer` event with id `FD_TIMER`
(`backend/event_loop.rs`). A message posted to a window (`Backend::wake`) runs one
more pass before the loop parks. With nothing due the park lasts up to 10 s,
a safety net only. LazyShell has no repeating timer: it wakes for those
sources and when its clock text next changes (docs/performance-plan.md P7).

**Worker threads and the waker (`backend/wakeup.rs`)**

A UI thread must not wait inside a Messenger call, so work that can take
long (an `elevd` approval, a paste that copies files) runs on a worker thread
and returns its answer as an app message through xui's `Proxy`. A proxy send
rings `Backend::waker`: the first `Ui::proxy` of a client app creates an
`eventfd` (the doorbell) and an `epoll` set holding it and the `watch_fd`
descriptor, and `park_client` then parks with that `epoll` descriptor as an
item. A ring
from any thread (descriptor tables are shared by `CLONE_FILES` threads) wakes
the park at once; the next tick's `Wake` drains the proxy inbox. An app that
never asks for a proxy parks exactly as before. A worker's Messenger handles
are its own (a thread has its own handle table), so it resolves the services
it calls; the platform clients cache per thread for that reason. Patterns in
the tree: `ConfigStore::detached` (Settings' machine-wide changes behind an
administrator's prompt) and `Session::detached` (Files' paste). The text
clipboard stays on the UI thread because `Backend::clipboard_text` is a plain
getter in xui; its calls are bounded (`clipboard::CALL_TICKS`) and fall back
to the in-process copy.

**Retitling a window (`SetTitle`, method 29)**

`SetTitle(surface, title)` renames a window after creation, so a document app
can show the file it holds (the Editor shows `note.txt - Editor`, `*` prefixed
while modified). Only the surface's creator may call it (`EACCES` otherwise,
`ENOENT` for an unknown surface). `xuid` (`user/src/bin/xuid/title.rs`) keeps at
most 128 bytes cut at a character boundary, drops control characters, trims the
result and keeps the old title if nothing printable is left; an unchanged title
is a no-op. A change repaints the title bar (and the Alt+Tab panel while it is
open, whose width follows the longest title), and sends the shell a
`SurfaceChanged` event of kind `Title` whose `title` field carries the new
name. The boot self-test prints `XUID:TITLE:PASS` (`title::selftest_titles`).
Clients that never call it keep their `CreateSurface` title; a client talking
to a compositor that predates the method gets `EINVAL`, which `xui-app` ignores.

**Opening from a tile (`HintOpenOrigin`, method 30)**

`HintOpenOrigin(surface, x, y, w, h)` tells the compositor where the task's
*next* `CreateSurface` should zoom open from, in place of its icon rectangle:
the rectangle is relative to the content origin of `surface`, which the caller
must own (`EACCES` otherwise, `ENOENT` if unknown). Files sends it when a
folder tile is double-clicked, so the wireframe leaves the tile. It is cosmetic
and untrusted: `xuid` (`user/src/bin/xuid/origin.rs`) translates it to screen
coordinates with 64-bit arithmetic, clamps it to the screen, ignores an empty or
off-screen rectangle (and one from a minimized surface), keeps one hint per
task, consumes it at that task's next `CreateSurface` and drops it after two
seconds. With a hint the animation is a single wireframe zoom from the rectangle
to the window (`Compositor::open_zoom`); without one the shell's
`HintLaunchOrigin` applies, else the window's icon rectangle
(`SetIconGeometry`). Placement and focus are never affected. An
older compositor answers `EINVAL`, which `xui-app` ignores. The boot self-test
prints `XUID:ORIGIN:PASS` (`origin::selftest_open_origin`).

**Focus on create**

A newly created non-desktop surface is raised to the top of the paint order and
focused (`window::focus_on_create`), so a window that just opened comes up in
front of the one that spawned it instead of behind it (the Files app
double-clicking a folder opens a new window). The first window still gets
focus; focusing the surface that already holds it sends no `FocusChanged`. The
boot self-test prints `XUID:FOCUS:PASS` (`window::selftest_focus_on_create`).
Only the shell may raise or focus an *existing* window (`ActivateSurface`, and `ActivateApp` for a click on one of the app's toasts), so
the portable explorer still reports a duplicate open in its status bar rather
than bringing the open window forward.

**Screen blanking**

After `sys/ui/screen/off_minutes` minutes (shadowed per account by `user/<uid>/ui/screen/off_minutes`, which Settings > Appearance > Turn off screen after writes) (`uitheme::KEY_SCREEN_OFF`; `0`, the
default, is never) with no key or pointer event, `xuid` paints the whole
screen black and hides the cursor (`xuid/idle.rs`). No display driver can
switch a monitor off here (the framebuffer is the firmware's or Bochs's), so
black is the whole feature; a monitor sees no picture and usually sleeps on its
own. The key is read with the theme keys and follows changes live; changing it
restarts the countdown. The first input afterwards wakes the screen and is
dropped when it is a press, a key or a wheel notch (a move or a release
carries on), so waking never types or clicks into the window below; keys
`inputd` delivers itself are held meanwhile with `NoteKeysHeld`. The
shutting-down screen and the trusted prompt wake a blank screen. Nothing yet
lets a video or game ask to stay awake, which is why the default is off.
Settings (Appearance, "Turn off screen after") writes the account's own key,
so it asks nobody; "Make this the default for everyone" publishes it as the
machine value through `elevd` like the theme keys, and "Reset to defaults"
clears it. The boot self-test prints `XUID:IDLE:PASS`
(`idle::selftest_idle`); serial markers `XUID:IDLE:SET|BLANK|WAKE`.
