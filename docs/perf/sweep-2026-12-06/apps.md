# Desktop apps and app framework: performance findings (read-only sweep)

Sorted by impact × confidence. All paths are relative to `E:\repos\lazyos\.claude\worktrees\system-performance-sweep-8c6471`.

---

### 1. The shell polls on a 30 ms timer, so the Start key, focus changes and service requests wait for the next tick
- **Refs:** `xui-app/src/shell/desktop.rs:36` (`TICK_MILLIS = 30`), `:137-138`, `:177-230` (tick); `xui-app/src/shell/link.rs:4-7`, `:149-170`; `xui-app/src/backend/event_loop.rs:149-226` (`park_client` waits only on window surface and session endpoints).
- **What the user sees:**
  - The Super/Start key (a `ShellEvent::StartMenu` from the compositor), taskbar focus and title updates, `os.lazy.shell` requests (notifications, tray) and toasts all wait for the next tick: up to about 30 ms of extra latency.
  - The shell also wakes about 33 times a second for the whole session, even when nothing is happening. That costs CPU on a guest that is often single-CPU.
- **Evidence:** `link.rs:6` says events "are drained on every heartbeat without parking". The shell subscription handle `ctx.events` is never added to the backend's wait set. `desktop.rs:34` still says "The backend's loop parks about a tick per window", which has been stale since P3.8 (`park_client` parks up to `CLIENT_IDLE_NS` = 1 s).
- **Fix sketch:**
  - Add a backend API to register extra endpoints in `park_client`'s `msg_wait_any_ns` set (or ring the `Wakeup` doorbell from the hub). Put `ctx.events` and the service endpoint in it and deliver a `Wake`.
  - Keep a slow timer (about 1 s) only for the clock and retries. The tray landing/attention pulse can arm its own short timer only while active.
- **Effort:** M. **Impact:** High. **Confidence:** High. **Tag:** perf.

### 2. The wallpaper is read, decoded and scaled on the shell's UI thread
- **Refs:** `xui-app/src/shell/desktop.rs:236-251` (`retheme` → `wallpaper.sync`); `xui-app/src/shell/wallpaper.rs:43-73`, `MAX_BYTES` 32 MiB and `MAX_PIXELS` 16 Mpx at `:23-25`.
- **What the user sees:** At login (first theme poll) and whenever the wallpaper changes, the desktop, taskbar and start menu all freeze while a JPEG/PNG of up to 16 Mpx is decoded and cover-scaled. That is plausibly hundreds of ms for a 4K photo.
- **Evidence:** `match load(path, screen) { Ok((image, size)) => { ... self.dark = mean_rgb(image.pixels(), ...` runs inside the heartbeat chore `retheme`.
- **Fix sketch:** Decode and scale on a worker (the `xui_work` / `deskscan::Scanner` pattern) and post a `DeskMsg::Wallpaper(Image, dark)`. Keep the old backdrop until it arrives.
- **Effort:** S-M. **Impact:** Med-High. **Confidence:** High. **Tag:** perf.

### 3. Opening the start menu makes blocking Messenger calls and, the first time, does icon-theme I/O and PNG decoding inside the painter
- **Refs:**
  - `xui-app/src/shell/menu.rs:104-109` (`open` → `ctx.reload_menu()`).
  - `xui-app/src/shell/ctx.rs:265-268`: `confd_get(deskmenu::KEY)` (bound `CONFD_TICKS` = 500 ms) and `list_apps()` (bound 250 ms), both on the UI thread before the panel is created.
  - Paint path: `xui-app/src/shell/menu.rs:430` → `themed.rs:105-118` → `libs/icontheme/src/lib.rs:157-188`. Each miss lists every directory in the theme chain (`breeze-dark` → `breeze` → `hicolor`, about 40+53 dirs per base), then decodes the PNG.
- **What the user sees:** A delay between clicking LazyOS (or pressing Super) and the menu appearing. It is worst on the first open, or when `init`/`confd` is busy (up to about 750 ms worst case with no answer).
- **Evidence:** `let stored = services::confd_get(deskmenu::KEY).ok().flatten(); let apps = services::list_apps();` runs on every open. `self.lookup.borrow_mut().find_first(theme, names, size, scale)` runs inside `paint_row`.
- **Fix sketch:**
  - Keep the menu model warm: refresh it from the scanner worker (it already calls `list_apps` every 10 s) or from `init`/`confd` change topics, and open with the cached model.
  - Resolve and decode row icons on the existing `menuicon` worker (it already rings the doorbell to repaint), or prefetch them right after `reload_menu` at startup.
- **Effort:** M. **Impact:** Med. **Confidence:** High. **Tag:** perf.

### 4. The theme feed makes 18 synchronous confd Gets every 3 s on the shell UI thread, although confd publishes changes
- **Refs:** `xui-app/src/shell/theme.rs:23` (`POLL_TICKS = 300`), `:78-121`. That is `ALL_KEYS` (7, `libs/uitheme/src/lib.rs:52`) × machine + user overlay, plus 2 clock keys and 2 wallpaper keys. Each Get is bounded at 500 ms (`services.rs:32`). `idl/confd.midl:69,75` defines the `system/confd/changed/{path}` and `user/{uid}/confd/changed/{path}` topics.
- **What the user sees:**
  - A periodic hitch in the taskbar and desktop (18 IPC round trips every 3 s). If confd stalls, the whole shell UI freezes for up to 18 × 500 ms.
  - A theme change appears up to 3 s late.
- **Evidence:** `for key in uitheme::ALL_KEYS { match self.theme_value(key) {` where `theme_value` makes two `services::confd_get` calls.
- **Fix sketch:** Subscribe to `system/confd/changed/sys/ui/#`, `.../sys/time/#` and the user topic with `fabric::Feed`, as `FailureFeed` does. Re-read only on an event, and do the re-read on a worker. The terminal already does this (`xui-app/src/bin/term/conf.rs:136-148`).
- **Effort:** S-M. **Impact:** Med. **Confidence:** High. **Tag:** perf.

### 5. Dropping files on the desktop copies them on the shell's UI thread
- **Refs:** `xui-app/src/shell/deskicons.rs:209` → `xui-app/src/shell/deskdir.rs:242-273` (`drop_into(paths, &dir, intent)`).
- **What the user sees:** Dragging a big file or folder onto the desktop freezes the taskbar, start menu and desktop until the copy finishes.
- **Evidence:** `let report = drop_into(paths, &dir, intent);` runs directly in the `on_drag_event` callback. The explorer's own paste already moves this work to `xui_work::spawn` (`xui-app/crates/explorer/src/window/clipboard.rs:43-66`).
- **Fix sketch:** Run `drop_into` on `xui_work::spawn` (or a scanner job), then trace and call `reload_desktop_now` from the answer message.
- **Effort:** S. **Impact:** Med. **Confidence:** High. **Tag:** perf.

### 6. Files (explorer) lists folders and deletes recursively on the UI thread
- **Refs:**
  - Listing: `xui-app/crates/explorer/src/window/nav.rs:65,103,174`, `window.rs:192` → `std_platform/fs.rs:52-67` (`read_dir` + `symlink_metadata` per entry). The comment there admits "a remote listing on a network mount, on the UI thread".
  - Delete: `window/actions.rs:61-80` → `fs.rs:73-83` (`fs::remove_dir_all`).
- **What the user sees:** The window freezes while it opens a large folder or an SMB/network-drive folder, and while it deletes a big tree.
- **Evidence:** `let listing = Listing::load(self.explorer.platform(), &dir, self.options.sort);` runs synchronously in `navigate`. `self.explorer.platform().remove(&path, recursive)` runs in `perform_delete`.
- **Fix sketch:**
  - Reuse the `Session::detached` + `xui_work::spawn` pattern that paste uses. Show "Loading..." and keep the old listing until the new one arrives, and drop stale answers by sequence number.
  - Do the same for delete, with a "Deleting..." status.
- **Effort:** M. **Impact:** Med. **Confidence:** High. **Tag:** perf.

### 7. The terminal drains the pty without a bound, so a flooding program can starve input and paint
- **Refs:** `xui-app/src/bin/term/output.rs:123-136`, called from `xui-app/src/bin/term/app.rs:125-127`.
- **What the user sees:** With `yes`, `cat /dev/urandom` or a huge log, the window can stop answering keys (including Ctrl+C), stop painting, and grow memory without limit. On SMP the producer can refill the pty as fast as it is read.
- **Evidence:** `while !self.hung_up { match self.master.file().read(&mut chunk) { ... Ok(n) => out.extend_from_slice(&chunk[..n]), Err(WouldBlock) => break,`. There is no byte or time budget, and the whole `Vec` is fed and painted only after the loop ends.
- **Fix sketch:** Cap one drain (for example 64-256 KiB or about 8 ms), feed it, and re-arm a 0 ms timer or set `fd_ready` again so input and present get a turn between batches.
- **Effort:** S. **Impact:** Med. **Confidence:** Med (depends on the kernel pty refilling while the reader runs). **Tag:** bug/perf.

### 8. The code editor rescans the whole file on every keystroke
- **Refs:**
  - `xui-app/crates/code-editor/src/buffer/mod.rs:202-248`: `invalidate_index` on each edit, then `index()` → `LineIndex::rebuild`, which does `line_to_char` for every line.
  - `max_line_cols` walks every char of every line.
  - `xui-app/crates/code-editor/src/paint/mod.rs:66-73` calls both on every paint.
- **What the user sees:** Typing lag that grows with file size in the Editor, Playground and LazyRAD IDE (noticeable at tens of thousands of lines or MBs).
- **Evidence:** `index.max_line_cols = None` happens on every rebuild (`index.rs:33`). The comment says "the next read rebuilds it in one linear pass", and paint reads it every frame after an edit.
- **Fix sketch:**
  - Use ropey's own `len_lines` and `line_to_char` directly; ropey indexes in O(log n), so the `starts` Vec is redundant.
  - Keep the max width incrementally: it only grows on edited lines, and is recomputed lazily, or on an idle worker, when the widest line shrinks.
- **Effort:** M. **Impact:** Med (large files only). **Confidence:** High. **Tag:** perf.

### 9. LazyRAD forms poll Messenger subscriptions every 50 ms
- **Ref:** `lazyrad-os/src/messenger.rs`, `POLL_INTERVAL_MS = 50` and `interval_ms()`.
- **What the user sees:**
  - Up to 50 ms extra latency on every `on_changed` or served-method handler in Rhai apps (the tool used for most small apps).
  - 20 wakes/s per idle form that has a subscription.
- **Evidence:** "How often a form with live subscriptions or services polls them." This breaks the AGENTS.md rule "Never poll on a timer".
- **Fix sketch:** Hook the fabric's broker doorbell into the backend's `Wakeup` (as `xui_app::fabric::Subscriber` does) and run `pump` on `Event::Wake`. Keep at most a slow safety-net timer.
- **Effort:** M (the `EventSource` trait lives in the LazyRAD runtime). **Impact:** Med. **Confidence:** High. **Tag:** perf.

### 10. Low-priority items
- **Terminal settings re-read:** every 10 s (`MOTION_TICKS = 1000`, `xui-app/src/bin/term/conf.rs:16,141-147`) the terminal re-reads all its `term` keys with synchronous confd Gets on the UI thread, although it already follows the change feed. Only the `motion` key needs a poll, if anything. S / Low / High / perf.
- **Clip pushes in paint:** the taskbar does `push_clip`/`pop_clip` per entry (`xui-app/src/shell/taskbar.rs:~404-410`) and the menu per row (`menu.rs:~444-450`), and the bar repaints in full on every hover transition (one custom node, `taskbar.rs` `set_hover` → `invalidate(root)`). This is cheap at taskbar sizes but against the "no clip on hot paint paths / damaged regions only" guidance. Drawing text with a max width, or invalidating only the old and new entry rects, would avoid it. S / Low / Med / cleanup.
- **Stale comment:** `desktop.rs:34` (see finding 1). S / Low / High / cleanup.

---

**Not checked:** I did not read the xui toolkit itself (`IconView`, `ListView` virtualization, text shaping cache), so O(n²) list rendering in big views is unverified. I also skipped the video, pdfview, archiver, mail and lazysky threading paths beyond confirming they spawn workers. Nothing was measured: impact estimates are from reading the code, not from a QEMU run or `UI:STALL` traces.