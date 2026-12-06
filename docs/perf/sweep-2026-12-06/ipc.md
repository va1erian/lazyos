## IPC fabric audit: user-perceived performance findings

Static reading only. Nothing was edited, built or booted. Findings are sorted by impact × confidence.

---

### 1. A topic subscription can go silent for good after one missed poll (lost doorbell)
- **Severity:** bug | **Impact:** High | **Confidence:** High on the mechanism, Med on how often it happens | **Effort:** S
- **Refs:**
  - `user/src/bin/messengerd/handlers.rs:235,266,320`
  - `libs/topicsbroker/src/broker.rs:353,447-456`
  - `kernel/src/ipc/channels.rs:141-144`
  - `kernel/src/ipc/channels/recv.rs` (`take_locked`: delivers a request whose txn has already timed out)
  - `user/src/messenger/topics_client.rs:76-81`
  - `user/src/central/feed.rs:166-169`
  - `xui-app/src/fabric/subscribe.rs:389`
  - `xui-app/src/fabric/subscribe/follow/core.rs:167`
- **What the user sees:** a feed stops updating with no error, permanently, until the subscriber restarts. Examples: logd stops journaling `system/events/#`, xuid misses the power overlay or a logout, elevd/init miss events, an xui app stops following theme or config. This is a classic "it works until the machine was busy once" bug.
- **Evidence:**
  - A bell rings once and is re-armed only when an owner's `NextEvent` finds the queue empty (`rung = false`, broker.rs:353). `bells_due` skips rung bells (`!sub.rung && sub.queued() > 0`).
  - A poll the broker has not received within `POLL_GRACE_TICKS = 3` ends as `TimedOut`. Clients map that to "empty": `Err(error) if error.is_timeout() => Ok(None)`. The broker also sends *no* reply for a truly empty poll (`Pulled::Empty | Pulled::Parked => {}`), so the client cannot tell "missed" from "empty".
  - The stale request still sits in messengerd's inbox. When the broker reaches it, the head event exists, the reply fails with ENOENT (`delivered()` returns false), and `rung` stays true.
  - Native `Feed::read` stops at the first `Ok(None)`. xui `Follow` makes one extra look (`pending`), so a native feed is lost after one miss and an xui feed after two. The broker then never rings again.
- **Fix sketch:**
  - (a) In `serve_request`, when a `NextEvent` head reply fails delivery, clear that subscription's `rung` (new `Broker::unring(id)`). `ring_bells` then re-rings at the end of the same turn.
  - (b) Have the broker always answer a poll that finds nothing with an explicit empty event (`topics_client::next` already treats `topic.is_empty()` as `None`). A timeout then means "missed", and clients can keep `pending` or re-poll instead of parking.
  - (a) alone closes the hang. Add a topicsbroker host test: poll missed → reply fails → bell re-rings.

### 2. confd flushes the whole volume on every `Set`, on its only thread; UI callers wait on it
- **Severity:** perf | **Impact:** High | **Confidence:** High on the code path, Med on latency (not measured) | **Effort:** M
- **Refs:**
  - `libs/confd/src/service.rs:275-279,305-317`
  - `libs/confd/src/fs.rs:64-69`
  - `user/src/bin/confd/storage.rs:74-75`
  - `kernel/src/process/fsops.rs:306-313`
  - `kernel/src/fs/mod.rs:316-317`
  - `kernel/src/fs/vfs/mountops.rs:24-27`
  - `user/src/bin/confd.rs:249-262`
  - `idl/confd.midl:36`
  - `xui-app/src/platform/confd_store.rs:18-21`
- **What the user sees:** a Settings toggle, the Volume output pick (`xui-app/src/bin/volume/outputs.rs:111`) or a Terminal preference write blocks its UI thread until the flush finishes. With other dirty data on the volume (webd cache, a download, a package install), a write can hit the 2 s IDL deadline and show "confd unavailable". Every other app's confd `Get` (for example at app launch) queues behind it, because confd is single-threaded on one shared channel.
- **Evidence:**
  - Each `Set` clones the whole store, re-encodes the whole store, then runs `write_file(TMP)`, `fsync(TMP)` and `rename`.
  - The native `SYS_FSYNC` is `fs::vfs_flush(...)` → `flush_target(id, path, true)`, and `if self.whole { return self.fs.flush(); }`. That is a flush of the **whole mount**, not of the file ("the flush is per-mount", fsops.rs:307-308).
  - The client comment says the store "commits behind ext2 write-back", which is not what happens.
- **Fix sketch:**
  - Make native fsync per node: `whole: false`, using the existing `flush_node`, the same path the ext2 suite's `fsync_file_leaves_other_files_dirty` test already covers. Keep `whole` for directory paths and `sync`.
  - In confd, coalesce: apply to memory, reply, then persist on a short debounce, or move the commit off the serve loop.
  - keyd (`secrets.rs:258-260`) and accountsd (`store.rs:46`) pay the same whole-volume flush.

### 3. The compositor polls the broker on a timer for theme and layout, and wakes 10×/s when idle
- **Severity:** perf | **Impact:** Med | **Confidence:** High | **Effort:** S
- **Refs:**
  - `user/src/bin/xuid/themefeed.rs:36,174-191,292-314`
  - `user/src/bin/xuid/layoutfeed.rs:27,87-91`
  - `user/src/bin/xuid/compositor.rs:186-192`
  - `user/src/bin/xuid.rs:218-221,362,387-398`
  - Contrast: `powerfeed.rs:67-77` and `loginfeed.rs:50-58` use `drain_rung` (bells).
- **What the user sees:** a theme or keyboard-layout change shows up to 250 ms late. Every 250 ms the Interactive-class compositor makes three synchronous round trips to Normal-class messengerd (two theme subscriptions and one layout) on its render loop. If the broker is busy, each one can stall a frame for up to the 30 ms poll grace, or up to `POLL_SERVICE_TICKS = 100` (1 s) once received. The idle desktop also wakes 10×/s (`IDLE_TICKS = 10` "only paces the pull feeds (theme, power) and reaping").
- **Evidence:** `const POLL_TICKS: u64 = 25;` then `match subscription.recv(Deadline::Poll)` in a loop. This breaks AGENTS.md "Never poll on a timer" and docs/messenger.md §7.2.1 ("none of them polls the broker on a timer").
- **Fix sketch:** attach bells to the theme and layout subscriptions (`Subscription::bell()`), add the bell handles to xuid's `wait_any` set, and drain only on a ring. With that, `IDLE_TICKS` can become "no deadline unless reaping or animating".

### 4. Priority inversion: Interactive callers block on Normal-class services, with poll bounds of 30 ms to 1 s
- **Severity:** perf | **Impact:** Med | **Confidence:** Med | **Effort:** M
- **Refs:**
  - `kernel/src/boot_spawn.rs:44-45`
  - `kernel/src/input/rawsys.rs:95,127` (only xuid, inputd and input drivers are raised to Interactive; a grep found no other `set_priority`/`raise_priority` callers)
  - `kernel/src/task/preempt.rs:325-346`
  - `kernel/src/ipc/channels.rs:141-150`
- **What the user sees:** under CPU load (webd/LazyWeb+), xuid and app UI threads that call messengerd or confd stall behind unrelated Normal tasks. The direct handoff helps only when the callee is parked in `recv`. It is refused if a higher-class task is runnable, and it is lost if the callee is preempted mid-turn. Nothing lends the caller's class to the callee.
- **Fix sketch:**
  - Cheapest: give messengerd (and probably confd and clipboardd) the Interactive class at spawn, as xuid is.
  - Better: a bounded class boost for a callee holding a pending transaction from a higher-class caller, set in `begin_call` and cleared on reply. Kernel change, so it needs the stronger review.

### 5. xui Follow drops a subscription and goes deaf for 2 s on a transient EAGAIN from the shared broker channel
- **Severity:** bug/perf | **Impact:** Med | **Confidence:** Med on the code, Low on how often it happens | **Effort:** S
- **Refs:**
  - `xui-app/src/fabric/subscribe.rs:383-390`
  - `xui-app/src/fabric/subscribe/follow/core.rs:17,186-195`
  - Contrast: `user/src/central/feed.rs:171-176` keeps the stream on `is_busy`.
  - `kernel/src/ipc/registry.rs:330-334` (all resolvers alias one endpoint)
  - `kernel/src/ipc/channels.rs:121,125` (`MAX_QUEUE_DEPTH = 64`, `MAX_OUTSTANDING = 64`)
  - `kernel/src/ipc/syscalls.rs:465` (`QueueFull | TooManyOutstanding` → EAGAIN)
- **What the user sees:** after a burst (one publish rings many bells and every app polls at once), an app can miss updates for 2 s. It then re-subscribes and gets the retained replay. Every topic client in the system shares one channel to messengerd, capped at 64 queued and 64 outstanding.
- **Evidence:** in `drain`, any non-timeout error lands in `drained.error`. That leads to `forget(id)` and `retry_at = now + RETRY_TICKS` (200 ticks), with no special case for -EAGAIN.
- **Fix sketch:** treat -EAGAIN like the native Feed does: keep the subscription and set `pending`/`more` so the next tick looks again. Longer term, topic clients could use `connect` (a private channel per client) instead of the aliased resolve.

### 6. Messenger round-trip cost has roughly tripled in the kernel and nothing in CI gates it
- **Severity:** perf | **Impact:** Med | **Confidence:** High that it regressed, cause unattributed | **Effort:** M to bisect
- **Refs:** `docs/perf/history.md` (rows "P6 all steps", "objects", "S8.3b", "S8.4a", "client API plan"); `docs/performance-plan.md:426`
- **What the user sees:** every IPC-bound interaction (input to app, app to compositor, settings, broker) costs more.
- **Evidence:**

  | Metric | Earlier | `770cef377` |
  |---|---|---|
  | `ipc_rt` p50 (in-kernel, no context switch) | 0.3-0.4 µs (P6/objects) | 1.1 µs |
  | `msg_rt` p50 | 5.4 µs | 9.9 µs |
  | Throughput | 851k msg/s | 374k msg/s |

  `ipc_rt` passed 0.7 µs at S8.3b and 1.0 µs at S8.4a on its way up. msgbench uses the raw syscall, so the user-library changes of Nov 12 do not explain the `msg_rt` move. The plan's gate (`--max-msg-rt-p50-us 10`) "nothing runs in CI", and 9.9 µs is just under it.
- **Fix sketch:** bisect `ipc_rt`, which is cheap and has no context switch, across S8.3a, S8.3b and S8.4a. Candidates to profile in `begin_call`/`reply`/`recv`: the per-message lock count (`CHANNELS`, `CREDS` 2-3×, `POLICY`, quota, handles, completion queue, task table); `completion::record` plus `wake_parked` on every reply; `endpointfd::ring`. Wire the gate into a perf workflow.

### 7. One synchronous broker round trip per event, plus one per empty re-arm
- **Severity:** perf | **Impact:** Low-Med | **Confidence:** High | **Effort:** M (IDL change)
- **Refs:**
  - `xui-app/src/fabric/subscribe.rs:315-333` (`MAX_DRAIN = 256`, one `NextEvent` call each, plus an `ack` call each for `Reliable`)
  - `libs/topicsbroker/src/broker.rs:265-270` (`event.clone()` copies topic and payload per matching subscriber)
- **What the user sees:** a burst of N events costs a UI thread N+1 round trips (about 10 µs each, much more if the broker is busy, see finding 4). Fan-out to S subscribers costs the single-threaded broker S×(N+1) turns.
- **Fix sketch:** a `NextEvents(max)` method that returns a batch, and lets a reliable subscriber ack the last sequence in the same call. Share payloads with `Rc<[u8]>`. Together with finding 1(b), the empty reply carries the re-arm.

### 8. Synchronous calls leave stale entries in the completion queue; WAIT_CALLS parks scan every channel
- **Severity:** perf/cleanup | **Impact:** Low | **Confidence:** High | **Effort:** S
- **Refs:**
  - `kernel/src/ipc/channels/call.rs` (`reply_owned`: `partner_wakes(|| completion::record(caller, txn_id))` on every reply)
  - `kernel/src/ipc/channels/completion.rs:59-77,91-101`
  - `kernel/src/ipc/channels/recv/waitset.rs:164-167`
  - `xui-app/src/backend/event_loop.rs:210-211`
- **What the user sees:** spurious UI-loop wakes, and a longer interrupts-off stretch while the global `CHANNELS` lock is held.
- **Evidence:** `await_reply` never removes the recorded id. A thread that mixes plain `call`s with `WAIT_CALLS` gets woken for stale ids, and the cap pops real entries. `caller_deadline` runs `for channel in channels.iter() { for txn in &channel.txns ...` on every WAIT_CALLS park.
- **Fix sketch:**
  - Skip `record` when the caller is (or will be) inside `await_reply` (for example, a flag on the `Transaction` set by the single-op `OP_CALL`), or remove the id in `take_outcome`.
  - Keep a per-task count or earliest deadline of pending calls instead of scanning.

### 9. Stale "bump allocator never reclaims" comments still drive design choices
- **Severity:** cleanup/perf | **Impact:** Low | **Confidence:** High | **Effort:** S
- **Refs:**
  - `user/src/heap.rs:1-12` (size classes up to 1 MiB are recycled), contradicted by:
  - `user/src/bin/healthd.rs:23-26,51-55` (`POLL_TICKS = 20_000`, so a 200 s reconcile "because" of the bump allocator)
  - `user/src/bin/messengerd.rs:121-124`
  - `user/src/bin/confd.rs:202-203`
  - `user/src/bin/logd.rs:109-110`
  - the xuid `MAX_INPUT` comment
  - Also `user/src/messenger/endpoint.rs:212,291`: `Endpoint::recv`/`poll_recv` zero-fill a fresh 16 KiB buffer per call, which `call` deliberately avoids (P7.4).
- **Fix sketch:** correct the comments. Re-decide healthd's reconcile period on its merits. Use an uninitialised `ReplyBuffer`-style allocation in `recv`/`poll_recv`.

---

**Could not check:**
- Not opened: clipboardd internals, the shell's notify service (`xui-app/src/shell/notify/service.rs`), and the kernel cost of `sys::write`/trace emission. Of the SCM_RIGHTS code, only the header of `kernel/src/ipc/pipe/reach.rs` was read; it says the #865 refused-edge cause is fixed.
- No latency was measured. The confd flush time, how often polls are missed under load, and the cause of the `ipc_rt` regression all need a run: `tools/perf/run.py`, plus a loaded-desktop session with `LAZYOS_TRACE` around the topic polls.
- Generated midlc code was read only for the confd client. It copies arguments to encode (`os_lazy_confd_v1.rs:683`), which matters little next to the syscalls.