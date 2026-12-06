# Compositing and drawing audit (xuid, display grant, xui-app client rendering)

These come from reading the code only. I ran nothing and built nothing. All paths are relative to `E:\repos\lazyos\.claude\worktrees\system-performance-sweep-8c6471`.

Some of this is already well optimised, so I did not report it:
- **Compositor:** compose skips anything an opaque layer covers (#360). The cursor is a cached sprite with save-under, and a pointer move presents only the old and new sprite rectangles.
- **Input:** pointer moves are coalesced, and a click only repaints what the focus change touched (P3.5).
- **Kernel present:** it is chunked, and it is a plain row copy when the screen buffer is already BGRA.
- **Clients:** they pace to `refresh_millihz`, and webd's direct painter writes straight into the shared buffer.

The findings below are what is left, most important first.

---

### 1. Web pages are channel-swapped twice per frame: BGRA→RGBA in webd, then RGBA→BGRA in xuid
- **Refs:** `webkit/port/app/paint.cpp:263-276` (`convertRect`: Skia BGRA to RGBA, one scalar pass per pixel); `user/src/messenger/display/canvas.rs:336-355,432,461` (`Canvas::blit` → `blit_row(…, swap = layout == Bgra)`); `user/src/bin/xuid.rs:291-295` (xuid composes in BGRA whenever the framebuffer is BGRA, which is the case on QEMU std VGA and the Intel boxes).
- **What the user sees:** heavier LazyWeb+ scrolling and frame drops at 1440p. Both scalar per-pixel passes cover 3-4 Mpx per scroll frame (the code comments say so).
- **Evidence:** `display.midl` has no pixel-format field (grep for layout/bgra found nothing). xuid assumes every client buffer is RGBA: `let swap = self.layout == PixelLayout::Bgra;`. User programs have no SIMD, so this is a 64-bit integer loop. The webd side is also scalar: `v = 0xff000000u | ((v & 0xffu) << 16) | …`.
- **Fix:** let a surface (or each `AttachBufferSlot`) declare its byte order in `display.midl`, and have xuid pick the plain-copy path when it matches the screen. webd then keeps Skia's BGRA and only forces alpha, or does nothing at all when the page is opaque. xuid's blit becomes a memcpy, and the second pass is gone. Ordinary xui apps (tiny-skia RGBA) could do the swap in the client's `copy_rect` into the slot instead: that is musl code with SSE2, and it removes xuid's scalar pass.
- **Effort** M (MIDL + midlc regeneration + xuid + webd + xui-app). **Impact** High for the browser, Med elsewhere. **Confidence** High. **Tag** perf

### 2. Client damage is merged into one bounding box, though the wire accepts 16 rectangles
- **Refs:** `xui-app/src/backend/render.rs:346-357` (`add_damage` unions), `:328-343` (`take_damage`), `:252` (`client.present(surface, slot, seq, compose)` sends one rect); `libs/surfbuf/src/lib.rs:22` (`MAX_DAMAGE = 16`); xuid already loops over a list (`user/src/bin/xuid/present.rs:194-203`).
- **What the user sees:** two small updates far apart in one window become a near-full-window repaint through every stage: painters, copy into the slot, xuid swap-blit, kernel present. Examples are a caret blink plus a status or clock change, or a throbber plus a hover. Pacing makes it worse, because up to 16 ms of damage piles into the one box.
- **Evidence:**
  ```rust
  Some(existing) => Rect::new(existing.left.min(rect.left), existing.top.min(rect.top),
                              existing.right.max(rect.right), existing.bottom.max(rect.bottom)),
  ```
- **Fix:** keep a small list (say up to 8). Merge two rects only when they overlap or when their union costs at most about 1.3x their combined area, and fall back to the bounding box past the cap. Run `paint_region`/`composite` once per rect, or teach the region code a rect list, then send the list in `Present`. `Slots::prepare`'s `stale` should take a list as well.
- **Effort** M. **Impact** Med-High. **Confidence** High (code). How often it happens per app is not measured. **Tag** perf

### 3. Maximize, restore, snap, minimize and unminimize block the whole compositor for about 240 ms, and the app is only told its new size afterwards
- **Refs:** `user/src/bin/xuid/anim.rs:59-91` (`zoom` is a blocking loop with `sleep_until_ns`), `:141-146` (`iconify`), `:151-156` (`deiconify`), `:163-168` (`zoom_two_step` is two zooms); `user/src/bin/xuid/maximize.rs:47-54` (Configure is sent after the animation, followed by `repaint_full`); `wm.rs:160-195` (snap and unsnap work the same way).
- **What the user sees:** the animation runs for `PHASE_NS + 2*TRAIL_LAG_NS` = 120 ms per zoom, so 240 ms for a two-step. During that time no request is served, so no client gets `FrameDone` or `BufferRelease` and every window on screen freezes (video, the terminal, page loads). Only after that does the maximized app learn its new size. Its old, smaller buffer is then drawn cropped and padded with `window_bg` (`render.rs` `draw_surface` strips) until it re-renders, which shows as a visible flash of empty window.
- **Evidence:**
  ```rust
  self.zoom_two_step(id, from, target);
  self.apply_window(id, target);
  self.set_minimized(id, false);
  self.configure_and_notify(id, ...MAXIMIZED...);
  ```
  The `anim.rs` header says "The compositor is single-threaded, so the animation is a short blocking loop".
- **Fix:** run these zooms the way the open animation already works: `tick_opening` / `opening.rs` is a per-pass animation that does not block. Then call `apply_window` and send `Configure` when the animation starts, so the client lays out and attaches its new slots while the wireframe flies. The order matters: `try_attach` records `surface.w`/`h` when a buffer is attached (`present.rs` `Mapping.width`), so `apply_window` must come before the Configure, and the window stays hidden until the animation ends. Sending Configure earlier inside the blocking loop would not help, because `AttachBufferSlot` is a request/reply call that the loop never serves.
- **Effort** M. **Impact** High for the feel of maximize and minimize. **Confidence** High. **Tag** perf

### 4. Several cheap changes trigger a full-screen recomposite and present
- **Refs:**
  - `user/src/bin/xuid/title.rs:53` (`SetTitle` → `repaint_full`)
  - `user/src/bin/xuid/shell.rs:274` (each Alt+Tab press) and `:288` (commit)
  - `user/src/bin/xuid/keys.rs:58` (Ctrl+Tab focus cycle) and `:102` (Escape closing Alt+Tab)
  - `user/src/bin/xuid/serve.rs:281-287` (`activate_surface`, a taskbar click)
- **What the user sees:** each of these redraws every visible pixel: one swap-blit plus a whole-screen kernel copy. The kernel copy alone runs about `present_mpx` p50 745.8 µs/Mpx, which is about 2.7 ms at 2560x1440 (`docs/perf/report.md`, n=7, dev profile, WHPX), before the compose time. The worst case is the Terminal: it retitles on every OSC 0/2 (`xui-app/src/bin/term/meta.rs:34-44`), so a prompt that sets the title costs a full-screen frame per command. Alt+Tab is the same on every Tab press, though only the centred panel changes.
- **Evidence:** `title.rs:51-53`: "The title bar and the Alt+Tab list show it. self.repaint_full();". The compose itself skips occluded pixels, so the waste is the area repainted, not overdraw.
- **Fix:**
  - **`SetTitle`:** repaint `surface.title_bar()`, plus the `alt_tab_panel` rect if Alt+Tab is open.
  - **Alt+Tab cycle:** repaint only the panel. Opening and closing it need only the old or new panel rect.
  - **Ctrl+Tab and `activate_surface`:** use `repaint_raised` (finding 5).
  - **Rest:** audit the other ~25 `repaint_full` sites the same way. I only opened the ones listed here.
- **Effort** S. **Impact** Med. **Confidence** High. **Tag** perf

### 5. A focus change repaints whole windows when only their frame changed
- **Refs:** `user/src/bin/xuid/event.rs:279-292` (`repaint_raised`).
- **What the user sees:** clicking from one window to another repaints both windows in full: content swap-blit plus present. Only the title-bar gradient and colour and the 1-px border differ, unless the raised window was actually covered. With two large windows at 1440p that is several Mpx per click.
- **Evidence:**
  ```rust
  if let Some(window) = raised.filter(|_| covered || before != Some(id)) { self.repaint(window); }
  ... .map(|surface| surface.window()); if let Some(window) = lost { self.repaint(window); }
  ```
- **Fix:** add a `chrome_rects(surface)` helper (title bar plus four border strips) and repaint only those for the window that lost focus, and for the raised one when `!covered`. Repaint the whole raised window only when it was covered. Ideally repaint only the parts that were covered: the region of `window` minus nothing that was above it before.
- **Effort** S. **Impact** Med. **Confidence** High. **Tag** perf

### 6. Title-bar drags recomposite once per pointer batch, not once per refresh, and repaint the bounding box of the old and new rects
- **Refs:** `user/src/bin/xuid/event.rs:69-83` (`pointer_move` → `move_dragged_window` → `self.repaint(damage)`), `:112-132` (`window.union(surface.window())`).
- **What the user sees:** while dragging a large window, xuid recomposes and presents up to the full union rect on every loop pass that brings a move. PS/2 runs at 200 Hz (P3.9), so that can be several frames per refresh. On the single-threaded compositor this crowds out client `Present`s, so apps visibly stall while a window is dragged. A diagonal move also repaints the two empty corners of the bounding box. I found no throttle in `pointer_move`; I did not open `drag_began`'s body.
- **Fix:** keep the newest drag position, and repaint at most once per `refresh.millihz()` interval, using the wait deadline the main loop already has. Repaint `old` and `new` as two rects (or `new` plus `old − new`) instead of their union.
- **Effort** S-M. **Impact** Med. **Confidence** Med. **Tag** perf

### 7. A multi-rect `Present` runs the whole repaint once per rect
- **Refs:** `user/src/bin/xuid/present.rs:194-203`; `user/src/bin/xuid/render.rs:36-56` (each `repaint` lifts the cursor, composes, stamps, makes one `display_present` syscall and records the meter).
- **What the user sees:** for up to 16 rects, a present makes 16 lift/stamp cycles and 16 present syscalls. This matters once finding 2 lands and for any client that already sends several rects.
- **Fix:** lift the cursor once, `compose` each rect, stamp once, and present each rect (or merged rects), all in one pass.
- **Effort** S. **Impact** Low now, Med after finding 2. **Confidence** High. **Tag** perf

### 8. The kernel present chunks by full screen-row bytes even when the damage is narrow
- **Refs:** `kernel/src/display/present.rs:44-46` (`chunk_rows(width)` uses the screen width), `:102`, `:144-148` (validates `rows * width * 4` of full rows).
- **What the user sees:** at a 2560-wide screen a chunk is 12 rows whatever the damage width. A tall narrow present (a sidebar, a scrollbar, a vertical strip) of 300x1440 takes 120 `breathe()` calls, each running `intx::service` and `preempt_point`, where about 13 would do. That adds present latency and possible task switches in the middle of a frame.
- **Fix:** size the chunk by `w * 4` bytes per row, which is what is actually copied, and validate only the `x..x+w` span of each row, or keep the full-row validation but count only copied bytes toward `CHUNK_BYTES`.
- **Effort** S. This is kernel code, so it needs the `display_fast_*` tests and a strong review. **Impact** Low-Med. **Confidence** High (code). **Tag** perf

### 9. Hidden work while minimized or blanked
- **Refs:** `user/src/bin/xuid/present.rs:216-228` (a minimized surface still gets `FrameDone` immediately); `idl/display.midl:120` (only the shell's `SurfaceChanged` carries `minimized`; no visibility or occlusion event reaches the client); `user/src/bin/xuid/render.rs:178-186` (every layer is composed first, then `powerfeed`/`idle` paints black over it).
- **What the user sees:** minimized or fully covered apps (video, animated pages) keep rendering at the refresh rate, taking CPU from the visible app on a mostly single-CPU system. While the screen is blanked, every client present is fully composed and copied and then overwritten with black.
- **Fix:**
  - Send clients a visibility change (minimized or fully occluded) through MIDL so they stop animating.
  - In `compose`, return right after painting the blank or power screen; `repaint` can skip composing the layers entirely while blanked.
- **Effort** S for the blank screen, M for the visibility event. **Impact** Low-Med. **Confidence** High. **Tag** perf

### 10. Smaller items (Low impact)
- **Region overflow causes overdraw.** `user/src/bin/xuid/region.rs:13,56-60`: when a subtraction would exceed 32 rects it is silently skipped, so with several overlapping windows the lower ones are fully swap-blitted under the upper ones. Correctness is fine. Count the skips with a trace counter before changing anything. **Confidence** Med that it happens in practice.
- **Extra damage copy in clients.** The canvas path composes into the tiny-skia `Surface` and then `copy_rect`s the damage into the slot (`xui-app/src/backend/render.rs:148-162`, `client_window/slots.rs:251-264`). That is one extra memcpy per damaged pixel, and the module header's "composes straight into the slot" holds only for the direct path. This is the natural place to do the RGBA→BGRA swap with SIMD (finding 1).
- **Stale comments.** The "bump allocator never reclaims" comments in `xuid/region.rs:4`, `pointer_feed.rs:24`, `meter.rs:52`, `refresh.rs:11` and `xuid.rs:299` are out of date: `user/src/heap.rs:1-12` recycles size classes up to 1 MiB. They push code into fixed-array contortions it no longer needs. **Tag** cleanup.
- **No vblank sync.** `FrameDone` goes out as soon as compose finishes, and the client pacer is open-loop. This is already documented as the S8 follow-up (zero-copy scanout P3.3, tear-free pipeline in the `xuid.rs` header), so it is a known item, not a new finding.

---

**What I could not check:**
- I have no runtime numbers for my own claims. The only measured figures are the existing `docs/perf/report.md` ones (`present_mpx`, dev profile, WHPX), and real-hardware WC framebuffer costs on the Kaby Lake and Alder Lake boxes were not checked.
- xui-canvas, tiny-skia and text shaping and glyph caching live in the external xui repo, which I did not audit. xuid's own chrome text uses build-time atlases with an O(1) lookup, which is fine.
- `libs/raster` turned out to be PWG print raster, not drawing. I read only the header of the webd damage crate (`xui-app/crates/damage`), and only `beam.rs` of gpud: it measures the refresh rate once at start and does no per-frame work.