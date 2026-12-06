## Browser and network stack: user-perceived performance findings

This was a read-only audit: nothing was built, booted or edited. Findings are sorted by impact × confidence. Already-fixed items are left out: patches 0032 (cookie fsync), 0033 (alt-svc rename), 0034 (parser yield), 0035 (WheelDone), 0022 and 0023 (select overflow), and P4.1–P4.5 (netd doorbell, 256 KiB windows).

---

### 1. OpenSSL in WebKit's NetworkProcess is built `no-asm`, and the reason given no longer holds
- **Refs:** `tools/webkit/recipes_net.py:8-9` and `:27` (`OPENSSL = ["linux-x86_64", ..., "no-asm", ...]`). Contradicted by `docs/tls-plan.md:64`: "XSAVE/XRSTOR per task (x87, SSE, AVX ...) ... AES-NI, PCLMULQDQ and AVX/AVX2 code work" (issue #822, `kernel/src/arch/cpu.rs`).
- **What the user perceives:** slow cold loads of HTTPS pages, and CPU contention during loads that delays input and paint.
- **Evidence:**
  - The recipe says "Built `no-asm`: portable C is slower but cannot execute an instruction LazyOS does not enable (it keeps AVX state off)". That premise is out of date.
  - `docs/lazyweb-performance-plan.md:223-224` (P4.4) says "TLS handshakes are about half the CPU of a cold ad-heavy page". The item is planned but not done.
- **Fix sketch:** drop `no-asm`. OpenSSL picks AES-NI, PCLMUL GHASH and the bignum/x25519 asm at runtime from `OPENSSL_ia32cap`, and its AVX check reads XCR0 itself, so it stays safe under `qemu64`/TCG. Then A/B the P0 cold-load table.
- **Effort:** S. **Impact:** High. **Confidence:** High (the fact); Med (the size of the gain). **Tag:** perf.

### 2. Every whole frame is copied three times inside webd before it reaches the shared slot
- **Refs:**
  - `webkit/port/app/paint.cpp:409-413`: WebKit paints into `paint.target`, then `convertBytes` writes `v.pixels`, then `sink->frame(v.pixels...)`.
  - `xui-app/crates/webd/src/events/mod.rs:432`: `slot.rgba.extend_from_slice(rgba)` copies into the event queue (or `pictures.post_whole`).
  - `xui-app/crates/webd/src/service/events.rs:225`: `memory.write(&frame.rgba)` copies into the shared slot.
  - The client then copies once more: `xui-app/crates/webkit-remote/src/sink.rs:37` (`post_frame_with(... slot.read_at(0, pixels))`).
- **What the user perceives:** loads, resizes, tab switches and "whole" repaints (anything that is not a scroll plus a few rectangles) cost several 14.7 MB passes at 2560x1440, on the CPU the page also needs. Frames arrive later and input is answered later.
- **Evidence:** the chain above. Deltas take the same path at rectangle size (`events/pictures.rs:104,114`).
- **Fix sketch:** convert BGRA to RGBA straight into the slot's shared memory. Either let the sink hand `paint.cpp` a destination pointer (slot or spare), or have `webd_ui_frame` own a slot-backed buffer. That removes the `v.pixels` copy and the queue copy. Keep `v.pixels` only for the probe "verify" mode.
- **Effort:** M. **Impact:** Med-High. **Confidence:** High (the copies exist); Med (the ms saved, not measured). **Tag:** perf.

### 3. `lazyhttps` (LazySky, LazyAgent) never reuses a connection and has no DNS cache
- **Refs:**
  - `xui-app/crates/https/src/http.rs:209-210`: `.max_idle_connections(0)` and `.max_idle_connections_per_host(0)`.
  - `xui-app/crates/https/src/resolve.rs:1-7`: inline `getaddrinfo` "without its answer cache".
  - The callers are `lazysky-core/src/images/pool.rs:100` (4 image threads) and `worker/mod.rs:40`.
- **What the user perceives:** LazySky's feed avatars and images, and API refreshes, each pay a DNS round trip, a TCP handshake and a TLS handshake. That is 2-3 extra RTTs per image on a real internet path, serialized per thread.
- **Evidence:**
  - The module doc says a connection is never pooled because "on LazyOS a thread's sockets are its own (`docs/tls-plan.md` §4.2)".
  - That is stale. `docs/architecture/processes.md:363-366` says threads made with `CLONE_FILES` share their descriptor tables (`task/fdshare.rs`, added 2026-10-03, before #918 on 2026-10-19).
  - Even under the old rule, pooling inside one thread's own `Agent` was safe.
  - TLS resumption is already on: rustls 0.23.45 `ClientConfig` builder sets `resumption: Resumption::default()`, so only the connect, the DNS lookup and the ECDHE are wasted.
- **Fix sketch:** set `max_idle_connections_per_host` to about 2-4 (and a small total). Optionally share one `Agent` across the image threads now that descriptor tables are shared. Add a small TTL-bounded answer cache in `InlineResolver`.
- **Effort:** S. **Impact:** Med (LazySky and LazyAgent only, not the browser). **Confidence:** High. **Tag:** perf.

### 4. webd paints at most every 33 ms, hard-coded and not tied to the display rate (scroll deltas included)
- **Refs:**
  - `webkit/port/app/paint.cpp:79`: `long long minIntervalUs { 33000 };`, overridable only in harness or probe images (`:89`).
  - `paint.cpp:542`: every `requestPaint` waits `lastStartUs + minIntervalUs - now`. There is no bypass for scroll or wheel; `wheel.cpp` and `pageUpdated` all go through `requestPaint`.
  - The pacer thread sleeps with `usleep` (`:511`), and per `docs/lazyweb-performance-plan.md:104` "a 33 ms wait is about 40 ms" at the 100 Hz tick.
- **What the user perceives:**
  - Page content updates at no more than about 25-30 Hz: CSS and JS animations, hover and click feedback, the caret and typing echo.
  - Scrolling looks smooth only because the window's scroll-ahead and bands hide it; newly exposed content still arrives at under 30 Hz.
  - It goes against AGENTS.md "pace to `GetOutput.refresh_millihz`".
- **Evidence:** the plan chose 33 ms for one CPU (`lazyweb-performance-plan.md:117,130`), before SMP. `docs/webd-plan.md:446` notes that loads come back in 32-34 ms "which is the engine's 33 ms paint pacer".
- **Fix sketch:** have the window pass webd its refresh interval (`ViewConfig`, or a `SetFrameInterval`), and use 1/refresh while the view is visible and input is recent. Keep 33 ms or more for hidden or background views and when the machine is loaded. Wake the pacer on a timed condvar instead of `usleep`, so a sooner request can cut the wait short.
- **Effort:** M. **Impact:** Med. **Confidence:** Med (a deliberate trade-off; measure on SMP with the browser monkey). **Tag:** perf.

### 5. The xui-app TLS crypto is built for size (`opt-level = "z"`)
- **Refs:**
  - `xui-app/Cargo.toml:303-304` sets `[profile.release] opt-level = "z"`.
  - Only `lazyhttps` and `lazysky-core` are raised to 3 (`:338-343`).
  - `rustls`, `nettls-crypto` and the RustCrypto crates (`aes-gcm`, `sha2`, `p256`, `p384`, `rsa`/bignum, `x25519-dalek`, `chacha20poly1305`) have no override. The same holds for the `nettls` workspace (`nettls/Cargo.toml:45-46`).
- **What the user perceives:** slower handshakes (RSA and ECDSA verify, X25519) and slower bulk decryption in LazySky, LazyAgent and `curl`/`fetch`.
- **Evidence:** the profile table above. The image and video crates already got O3 overrides for the same reason.
- **Fix sketch:** add `[profile.release.package.<crate>] opt-level = 3` for the crypto crates (or `"*"` with size exceptions). Measure with the `tlsfix` handshake count before and after.
- **Effort:** S. **Impact:** Med (smaller after finding 3 is fixed). **Confidence:** Med (gain not measured). **Tag:** perf.

### 6. Only 64 AF_INET sockets system-wide; past that, `socket()` returns ENFILE
- **Refs:** `kernel/src/ipc/inet/mod.rs:53` (`MAX_SOCKETS: usize = 64`) and `:213`; `kernel/src/process/linux/inet.rs:115-116` (`return err(ENFILE)`); `libs/netstack/src/stack/sockets.rs:24`.
- **What the user perceives:** on heavy sites, or with several tabs plus LazySky and webd's DNS, sub-resources fail to load (missing images or scripts) rather than queue.
- **Evidence:**
  - The cap is shared by every process. Each musl lookup and each curl threaded-resolver lookup also takes a UDP slot.
  - The kernel slot is freed soon after close (`user/src/bin/netd/inet/flow.rs:193-201`: acked once the app's bytes flush), so only live connections count.
  - Idle keep-alive connections in curl's connection cache do count.
  - Raising the cap is not free: each stream costs 2×256 KiB, allocated and zeroed in netd (`sockets.rs:199-203`).
- **Fix sketch:**
  - In the WebKit port, set `CURLMOPT_MAX_TOTAL_CONNECTIONS` (about 32) and `CURLMOPT_MAXCONNECTS`, so curl queues instead of failing.
  - Add an ENFILE counter or trace to see whether real sites hit the cap.
  - Then raise the cap, with a smaller send buffer (browsers mostly receive).
- **Effort:** S-M. **Impact:** Med if hit. **Confidence:** Low-Med (I could not read WebKit's curl connection limits; the tarball is not in the checkout). **Tag:** bug/perf.

### 7. netd makes one `inet_read` syscall per established socket on every pass, idle or not
- **Ref:** `user/src/bin/netd/inet/flow.rs:76-81`. `socket_send_with(...)` calls `from_app`, and `from_app` calls `sys::inet_read` whenever the stack socket has send room, which an idle socket always has. `pump` walks every entry on each pass (`inet.rs:221-229`).
- **What the user perceives:** each arriving frame batch and each doorbell costs O(open sockets) syscalls in netd. With WebKit holding 20-40 idle keep-alive connections, that is CPU taken from page and paint during loads, and download throughput drops as connections pile up.
- **Evidence:** the code path above. It is not measured with many idle sockets; `docs/perf/network.md` used one stream.
- **Fix sketch:** have the kernel's AF_INET doorbell carry a ready set of socket ids that rang (wrote, read or closed). Only service those, plus sockets whose stack state changed (`Net::poll` can return the touched handles).
- **Effort:** M. **Impact:** Low-Med. **Confidence:** Med. **Tag:** perf.

### 8. netd wakes every 200 ms while any socket is open
- **Refs:** `user/src/bin/netd.rs:270-272` (`if netd.net.socket_open_count() > 0 { wait = wait.min(next_sweep - tick) }`); `netd/sock.rs:29` (`SWEEP_TICKS: u64 = 20`).
- **What the user perceives:** nothing visible. It is idle CPU and wakeups on battery or real hardware, and it goes against the "never poll on a timer" rule.
- **Evidence:** the sweep skips every Linux-program socket (`parked.rs:217`, `owner >= OWNER_BASE`). Yet `socket_open_count` counts them, so the browser's idle keep-alive connections keep netd ticking at 5 Hz.
- **Fix sketch:** count only Messenger-owned sockets for this wait, or reap owners on a task-exit notification.
- **Effort:** S. **Impact:** Low. **Confidence:** High. **Tag:** cleanup/perf.

### 9. No DNS cache anywhere, and a lost DNS packet stalls for musl's default 2.5 s
- **Refs:**
  - `libs/netstack/src/resolvconf.rs:22-38` writes only `nameserver` lines (no `options`), so musl uses timeout 5 s and 2 attempts, which means a 2.5 s retry interval.
  - netd's own resolver has no cache (`stack/dns.rs`, `netd/resolve.rs`).
  - Linux programs query the upstream server directly.
- **What the user perceives:** every new host costs a full DNS round trip outside curl's in-process cache: LazySky, `curl`, `fetch`, a new NetworkProcess. On lossy Wi-Fi, one dropped reply stalls the load for 2.5 s.
- **Fix sketch:** write `options timeout:1 attempts:3` (or similar) into the generated file. Longer term, a small caching stub in netd on 127.0.0.1:53, honouring TTLs, with `resolv.conf` pointing at it.
- **Effort:** S (options); M (cache). **Impact:** Low-Med. **Confidence:** Med. **Tag:** perf.

### 10. The window thread allocates and zero-fills a fresh buffer for every delta rectangle and every band
- **Refs:** `xui-app/crates/webkit-remote/src/sink.rs:46` (`let mut rgba = vec![0; row_bytes * r.height ...]` per patch); `xui-app/crates/webd-client/src/full/frames.rs:239` (`let mut rgba = vec![0; bytes]` per band). A band can be the view width × up to 1024 rows (`full/mod.rs:46`), about 10 MB at 2560 wide.
- **What the user perceives:** extra work on the UI thread during scrolling, when bands and deltas are busiest.
- **Fix sketch:** read straight from the slot into the mailbox's buffer (as `post_frame_with` does for whole frames), or reuse a spare `Vec` pool and skip the zero-fill (`Vec::with_capacity` plus a read into the spare capacity).
- **Effort:** S. **Impact:** Low-Med. **Confidence:** High. **Tag:** perf.

### 11. No interrupt moderation on the e1000 and rtl8168 drivers
- **Refs:** `libs/e1000/src/regs.rs` has no ITR (0x00C4), and `libs/rtl8168/src/regs.rs` has no IntrMitigate (0xE2); a case-insensitive grep found neither.
- **What the user perceives:** on real gigabit hardware, roughly one interrupt per received frame during fast downloads, which steals CPU from the browser. virtio is fine: 283k frames for about 10k interrupts in `docs/perf/network.md`.
- **Fix sketch:** program ITR (for example about 8000 interrupts per second) and the rtl8168 mitigation register. Measure with `nicctl` on the NUC.
- **Effort:** S. **Impact:** Low-Med (real hardware only). **Confidence:** Med. **Tag:** perf.

### 12. The WebSocket worker thread still wakes every 20 ms while any WebSocket is open
- **Ref:** `webkit/patches/0023-webcore-curl-stream-scheduler-polls.patch`, header: "each pass polls the streams' sockets ... for up to the same 20 ms, with or without a socket".
- **What the user perceives:** 50 wakeups per second in the NetworkProcess for as long as a chat or live-news site stays open. It is idle CPU, not jank.
- **Fix sketch:** poll with no timeout, plus an eventfd that `send()` and stream add/remove write to.
- **Effort:** S. **Impact:** Low. **Confidence:** High. **Tag:** perf.

### 13. A lost final segment waits out smoltcp's 1 s minimum retransmit timeout
- **Ref:** smoltcp 0.14 `socket/tcp.rs:155` (`RTTE_MIN_RTO: u32 = 1000`); `libs/netstack/Cargo.toml` uses it unpatched.
- **What the user perceives:** on lossy Wi-Fi, a lost final segment of a request (no duplicate ACKs follow it) stalls about 1 s. Linux's minimum is 200 ms.
- **Fix sketch:** vendor or patch smoltcp to make the minimum configurable (about 200 ms).
- **Effort:** M. **Impact:** Low. **Confidence:** Med. **Tag:** perf.

---

**What I could not check:**
- WebKit's curl connection limits (total and per host) and its DNS cache timeout: the WebKitGTK tarball is not in the checkout, so the risk in finding 6 is unconfirmed.
- Nothing was measured. Gains for findings 1, 2, 4, 5 and 7 need A/B runs (`tools/perf/run.py`, the browser monkey, `tools/net/bulk.py`).
- I did not read the mailbox-to-xuid present path (`xui-webkit` `mailbox.rs`, the compositor) or the rest of the WebProcess patches beyond their headers.