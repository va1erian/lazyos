# Input path audit: findings

The PS/2 path is in good shape. Pointer motion merges at the tail of the kernel bus ring, inputd sends one coalesced move per drain, and xuid merges again with `supersedes`. The cursor is a save-under overlay, so a move recomposes nothing, and inputd and xuid wake on doorbells. The latest report (`docs/perf/report.md`) gives `input_present` p50/p99 of 78/118 µs. The real problems are in USB, in backpressure, and in a few leftover polls. Sorted by impact × confidence:

### 1. A plugged-in USB stick adds up to 10 ms to every USB keyboard or mouse report, and holds HID reports during each storage request
- **Refs:** `user/src/bin/usbd.rs:246-259`, `user/src/bin/usbd/bus.rs:150-162`, `user/src/bin/usbd/msc.rs:166`, `kernel/src/block/provider/sys.rs:143-152`, `user/src/bin/usbd/hc_events.rs:24-42`
- **What the user sees:** with a stick present, USB keyboard and mouse input lags by 0-10 ms (5 ms on average) and moves less smoothly. While the stick is busy, HID reports wait until each 64 KiB request finishes. Memory notes say the Alder Lake box keeps `/home` on a USB stick, so that box always hits this.
- **Evidence:** the idle loop runs `if !busy && !controllers.iter_mut().any(|c| c.wait_storage(..)) { irq::park(..) }`. `wait_storage` calls `msc.serve(.., sys::clock() + 1, ..)`, which goes to `storage_next(.., deadline)`, and the kernel parks until that deadline (`deadline = (packed >> 32).clamp(now, ..)`). So the controller's interrupt endpoints are not waited on while a stick is live. The code admits it: "with one plugged in the idle wait stays its one-tick serve" (usbd.rs:253). Separately, during a request `Hc::wait_until` pumps every event, HID transfer completions included, into `pending`, and `Controller::poll` only handles them after the request is done.
- **Fix sketch:** give the block-provider queue a doorbell in the wait set (a `WAIT_STORAGE` flag, or post a message on a channel the kernel makes). Then `irq::park` waits on the controller IRQ endpoints, the audio endpoint and the stick queue together, and the 1-tick serve goes away. As a second step, handle HID `TRANSFER_EVENT`s found in `pending` inside `wait_until`, or between the bulk stages of a request.
- **Effort:** M · **Impact:** High (real hardware) · **Confidence:** High · **perf**
- The perf harness has no USB coverage (`usb_input_present n=0` in report.md), which is why nobody caught this. A QEMU `usb-mouse` plus `usb-storage` run would measure it.

### 2. Events from inputd to the compositor are dropped silently when xuid's queue is full, including button edges and session notices
- **Refs:** `user/src/bin/inputd/hub.rs:271-281` (`shell_event`), `user/src/bin/inputd/pointer.rs:70-89`, `kernel/src/ipc/channels.rs:121` (`MAX_QUEUE_DEPTH = 64`)
- **What the user sees:** after xuid stalls for 64 pointer events (about 64 ms with a 1000 Hz USB mouse, or a blocking animation or slow compose), a click (press plus release) can vanish. A `SessionOpened`/`SessionClosed`/`GrabChanged` notice can also be lost, so keys go down the wrong path (legacy vs session). Nothing is traced.
- **Evidence:** `if let Err(Error::Errno(code)) = shell.events.send(&parcel) { if code == -errno::EPIPE { self.shell_lost(); } }`. Any other error, such as EAGAIN, is discarded. Client sessions do get a bounded backlog (`delivery.rs:74-99`), but the shell channel has none. `note_pointer_sent` also arms the key barrier for a press that may never arrive, which delays keys by up to `HOLD_TICKS` = 250 ms.
- **Fix sketch:** on EAGAIN, keep a small shell outbox. Motion-only `PointerEvent`s replace each other (the pointer state is absolute), while button edges and session/grab notices queue in order. Flush it each pass, as the client backlogs are flushed, and wake on it like `BACKLOG_TICKS`. Add a `DROP` trace like the client path has.
- **Effort:** S-M · **Impact:** Med · **Confidence:** High (code); Med (how often it happens) · **bug**

### 3. Window drag and resize recompose at mouse rate, not at the refresh rate
- **Refs:** `user/src/bin/xuid/event.rs:66-80` (title-bar drag), `user/src/bin/xuid/event.rs:56-64` (drag-and-drop and resize), `user/src/bin/xuid/render.rs:36-56`
- **What the user sees:** dragging a large window at 1440p with a fast USB mouse burns CPU on composes no display shows. Client frames and requests queue behind them (xuid serves one request per loop pass), so other windows stutter during a drag.
- **Evidence:** each coalesced move does `let damage = self.move_dragged_window(active, new); self.repaint(damage);`, which composes the union of the old and new window rectangles and presents it synchronously. Coalescing only merges what is already queued. With inputd waking once per bus publication, compose rate is roughly the mouse rate (up to 1000/s), capped only by compose time. xuid only paces the zoom animation (`anim.rs` `FRAME_NS`); nothing else follows `refresh.millihz()`, though AGENTS.md says to pace to `GetOutput.refresh_millihz`.
- **Fix sketch:** during a drag or resize, collect the damage and compose at most once per refresh slot (deadline = last present + 1/refresh). The cursor can still use the cheap `move_cursor` path between slots.
- **Effort:** M · **Impact:** Med · **Confidence:** Med (compose cost at 1440p not measured; no drag metric exists in `docs/perf`) · **perf**

### 4. PS/2 bytes collected during a long syscall are decoded only at the next timer tick
- **Refs:** `kernel/src/arch/idt.rs:470-496`, `kernel/src/arch/irq_window.rs:94-97,166-168`, `kernel/src/fs/ext2/volio.rs:125-182` and `fsimpl.rs:47-123` (direct `ps2::service()` calls), `kernel/src/task/schedule.rs:248-252`
- **What the user sees:** a key or click during file I/O (package install, fsync, writeback) arrives up to 10 ms late, on top of the syscall's own length.
- **Evidence:** inside a window, IRQ1/IRQ12 only collect (`if super::irq_window::is_open() { ps2::service(); }`). The ext2 poll points also call `service()`, which empties the i8042, so no new IRQ1 fires. `dispatch()` runs only from `on_irq` (IRQ1/12 outside a window) and from the boot CPU's `tick_prologue`. The comment in irq_window.rs ("at the latest just after the syscall returns") is optimistic.
- **Fix sketch:** at syscall exit (interrupts off, no locks held, the same context as `tick_prologue`), run `ps2::dispatch()` when `PENDING` is set. That is one atomic load on the fast path.
- **Effort:** S · **Impact:** Low-Med · **Confidence:** High · **perf**

### 5. The legacy display input stream is still fed on every PS/2 packet and key, which xuid then drains and throws away
- **Refs:** `kernel/src/input/mouse.rs:232-251`, `kernel/src/input/keyboard.rs:139-187`, `kernel/src/display/input.rs:15-62`, `user/src/bin/xuid/held.rs:89-108`, `user/src/bin/xuid.rs:352-354`
- **What the user sees:** nothing directly. It is wasted work on the hot path: an extra IRQ-time queue push per packet, at least one extra `display_input_poll` syscall per xuid pass, and a second xuid wake per keypress (the legacy key doorbell plus inputd's `KEYACTIVITY`). When xuid stalls, mouse moves in the shared 256-entry legacy queue push out the legacy keys that non-session windows rely on.
- **Evidence:** `if crate::display::bound() { if dx != 0 || dy != 0 { crate::display::push_pointer_move(..) } ... }`, followed in xuid by `if !(inputd_pointer && event.kind.is_pointer()) { push(event) }` (dropped). `arm_key_doorbell` returns "input waiting" whenever `EVENTS` is non-empty, so a legacy move queued between drain and park causes a wasted pass.
- **Fix sketch:** have the kernel stop pushing pointer events to the legacy queue once xuid takes the pointer from inputd (a display-grant flag set by a syscall or by `SetBounds`). Longer term, retire the legacy key stream for session windows. This matches the "no backward compat" preference.
- **Effort:** S · **Impact:** Low-Med · **Confidence:** High · **perf/cleanup**

### 6. Timer polls left in the input path
- **Refs:** `user/src/bin/xuid.rs:221` (`IDLE_TICKS = 10`, 10 wakes/s "only paces the pull feeds (theme, power) and reaping"), `user/src/bin/inputd.rs:63` (`IDLE_TICKS = 50`, for the confd layout pull subscription), `user/src/bin/inputd/config.rs:52-66` (a `watch.recv(Deadline::Poll)` syscall on every input pass), `user/src/bin/usbd/irq.rs:35` (100 ms fallback; 100 Hz with a stick, see #1)
- **What the user sees:** idle CPU and battery cost. The report measures 124 context switches/s on an idle desktop.
- **Fix sketch:** put the confd, theme and power watches on push subscriptions (`fabric::Subscriber`) in the wait set, and only call `config.poll()` when that endpoint is ready.
- **Effort:** S-M · **Impact:** Low · **Confidence:** High · **perf**

### 7. Minimize and maximize zoom animations block xuid for about 240 ms
- **Refs:** `user/src/bin/xuid/anim.rs:1-37` (`PHASE_NS = 100 ms` plus 2 × 10 ms trail lag, two phases per move, "a short blocking loop")
- **What the user sees:** for about a quarter second after a minimize or maximize, clicks and keys are held and no client request is served, so app presents and window creates freeze. The cursor keeps moving.
- **Fix sketch:** run the zoom as a frame-paced state in the main loop, like `opening()`, instead of a blocking loop.
- **Effort:** M · **Impact:** Low-Med · **Confidence:** Med (duration taken from the constants, not timed) · **perf**

### 8. An xui app with more than 4 windows falls back to a 10 ms poll
- **Refs:** `xui-app/src/backend/event_loop.rs:150-177`, `libs/lazyos-sys/src/msg/abi.rs:101` (`WAIT_MAX_ENDPOINTS = 8`), `OVERFLOW_PARK_NS = 10 ms`
- **What the user sees:** each window uses 2 handles (events plus input session), so from the fifth window on, input to the extra windows waits up to 10 ms.
- **Fix sketch:** park on one epoll or wait set holding all the endpoints, or raise the cap.
- **Effort:** S-M · **Impact:** Low · **Confidence:** High · **perf**

### 9. Cleanup: stale docs and a dropped horizontal wheel
- `kernel/src/input/bus.rs:51-53` (`TURN_PRESSURE`) still says "`inputd` drains every 20 ms"; it now wakes on a doorbell.
- `bus.rs:107` says `RawEvent.ts_ns` has "PIT-tick (10 ms) resolution", but `now_ns()` uses the TSC.
- `user/src/bin/xuid/pointer_feed.rs:28-52` `translate` ignores `wheel_h`, so horizontal scroll from USB mice never reaches apps.
- **Effort:** S · **Impact:** Low · **Confidence:** High · **cleanup**

## What I could not check
- I took no runtime measurements: no compose cost during a drag, no xuid stall lengths, and no USB HID latency (the harness does not cover USB).
- I did not read virtio-input (there seems to be none), the gpud present path (a hardware cursor plane is already planned as G6 in `docs/kabylake-gpu-plan.md`), or how xui-app widgets handle hover moves beyond the coalescer.
