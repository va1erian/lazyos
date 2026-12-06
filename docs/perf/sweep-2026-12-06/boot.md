## Boot, login and shutdown audit: user-perceived latency findings

This was a static read only. I did not run any builds or QEMU, so the time costs below are my estimates, not measurements. Sorted by impact x confidence.

### 1. The login screen and desktop wait for all of `pkgd`'s startup work on every boot, even when nothing needs installing
- **Refs:** `user/src/bin/xuid.rs:245-249`, `user/src/bin/xuid/provisioning.rs:38-91`, `user/src/bin/pkgd.rs:134-191`, `user/src/bin/pkgd/reconcile.rs:33-110`, `user/src/bin/pkgd/audit.rs:49-69`
- **What the user sees:** the text console stays on screen longer before the login screen (or the autologin desktop) appears, on every boot.
- **Evidence:**
  - Before it binds the display, `xuid` calls `provisioning::wait_for_core_packages()` and returns only when `state.done` is set.
  - `pkgd` answers `Provisioned` only once it reaches its request loop. Before that, in order, it runs: `state.audit.load()` (reads and hash-verifies the whole `pkg.log`), `revoke_stale_dev_labels()`, `reconcile()` and `begin_provisioning()`.
  - `reconcile` does this for every installed row (39 package sources under `xui-app/packages/`): an exists check, a manifest file read and parse, one `mimed` register call per MIME verb, `policy::load` syscalls for the app and each child label, and possibly a `confd` put.
  - The greeter is an `xuid` client, so it cannot show until then.
  - `pkgd` itself starts only after `confd` and `mimed` are ready (`init/state.rs:296-300`).
  - The purpose of the gate is to hide the disk-heavy *install* pass, but in the steady state `provision::up_to_date` is true and there is nothing to hide.
- **Fix sketch:** split "provisioning has work" from "startup done".
  - `pkgd` does the stamp check first: `shipped_set` plus `registry.list` plus `up_to_date`. These are cheap.
  - When nothing is to be installed, it publishes or answers a "nothing to provision" state at once. Alternatively, `xuid` subscribes to the `system/events/pkg/provision` events `init` already follows, instead of calling.
  - Audit verify and `reconcile` then run while the greeter comes up.
  - `init`'s autostart must still wait for `reconcile`, because launches need the label policy loaded. Keep that wait on `done`, and gate `xuid` on a new earlier signal.
- **Effort:** M. **Impact:** High (it sits on the critical path to the first desktop frame on every boot). **Confidence:** High that it is on the critical path; Medium on how many ms. **Tag:** perf

### 2. `keyd` runs about 10 Argon2id derivations in its boot self-test before it registers
- **Refs:** `user/src/bin/keyd.rs:111-142`, `user/src/bin/keyd/selftest.rs:56-91`, `libs/crypto/src/kdf.rs:65-69`, `user/src/bin/init/ready.rs:21-38,104-109`, `user/src/bin/init/autostart.rs:131-137`
- **What the user sees:** after login, the session's autostart apps open later. `wlanmd` (which depends on `keyd`) also starts later.
- **Evidence:**
  - `self_test(&mut keyd)` runs every boot, unconditionally, before `registry::register` and `notify_ready`.
  - It makes 3 `provision` calls (lines 59, 72, 74) and 7 `verify` calls (lines 66, 69 x2, 76 x2, 84 x2). Each is an Argon2id derivation at `INTERACTIVE` cost (`m_cost_kib: 1024, t_cost: 3`). An unknown user still pays a dummy derivation.
  - `keyd` is in `ANNOUNCES`, and `autostart.step` waits for `ready::settled`, meaning every announcing row must be ready.
  - Estimate: roughly 10-20 ms per derivation at `-Os`, so about 0.1-0.2 s per boot under WHPX, and seconds under TCG.
- **Fix sketch:** register and `notify_ready` first, then run the self-test (or put it behind `BOOT_SELFTESTS`). Alternatively, keep a single Argon2 known-answer test at `RFC9106_TEST` cost; it already exists in `kdf.rs` tests. The wrap, HMAC and SHA-256 known-answer tests are cheap and can stay.
- **Effort:** S. **Impact:** Med. **Confidence:** High on the code path; Medium on the ms figure. **Tag:** perf

### 3. LazyShell decodes and scales the wallpaper on its UI thread at session start
- **Refs:** `xui-app/src/shell/desktop.rs:212-214,242-250`, `xui-app/src/shell/wallpaper.rs:43-58,88-117`
- **What the user sees:** with a desktop picture set, the shell and taskbar freeze briefly right after login, and again whenever the picture is changed in Settings.
- **Evidence:**
  - `chore("retheme", || self.retheme(ui))` leads to `Wallpaper::sync`, then `load()`.
  - `load()` does `read_to_end`, then `Image::decode(&bytes)`, then `cut.resized(target.0, target.1)`, all on the UI thread.
  - The shipped `Aurora.jpg` is 2560x1440 (I checked the JPEG header), so this is a full 3.7 MP software decode plus a resize to screen size.
  - AGENTS.md says the UI thread does no decoding.
  - The default is no wallpaper (`libs/uitheme/src/wallpaper.rs`), so this only affects users who chose one.
- **Fix sketch:** decode and fit on a worker thread (the shell already has an off-thread scanner via `ctx.start_scanner(ui.proxy())`). Hand the finished `Image` back through the proxy and paint the plain colour until it arrives. Optionally cache the fitted picture per screen size in `~/.cache`.
- **Effort:** S-M. **Impact:** Med. **Confidence:** High on the code; Medium on the ms figure. **Tag:** perf

### 4. `usbd` brings up connected ports one after another, each paying a full 100 ms debounce
- **Refs:** `user/src/bin/usbd/bus.rs:81-86,165-192`, `user/src/bin/usbd/port.rs:15,82-95`, `user/src/bin/usbd/hub.rs:138-141,186`
- **What the user sees:** on a real PC, the USB keyboard and mouse start working later, and a `/home` kept on a USB stick (which `init/home.rs` waits for) mounts later.
- **Evidence:**
  - `scan()` loops `for root in 1..=ports { self.root_changed(root) }`.
  - Each connected USB 2 port goes through `enable_usb2`: `sleep_ms(DEBOUNCE_MS)` (100 ms), then a reset wait of up to 50 ticks, then `sleep_ms(RESET_RECOVERY_MS)`, then enumeration, before the next port is looked at.
  - Hub ports repeat the 100 ms debounce one at a time (`hub.rs:186`).
  - Four devices cost about 0.5 s or more of debounce alone.
- **Fix sketch:** read `PORTSC` for every root port first, sleep one shared 100 ms debounce for all connected ports, then reset and enumerate each. Do the same for hub ports.
- **Effort:** M. **Impact:** Med (real hardware only). **Confidence:** Med. **Tag:** perf

### 5. `pkgd` re-reads and re-verifies its whole audit log on every start, and the log only grows
- **Refs:** `user/src/bin/pkgd/audit.rs:20-23,49-69`, `libs/pkgstore/src/audit.rs:121-163`, `user/src/bin/pkgd.rs:156-158,206-209`
- **What the user sees:** a slowly growing part of finding #1's delay on long-lived OS volumes (rebuilds keep `/logs`), plus a stall each time `pkgd` restarts itself to give back memory.
- **Evidence:**
  - "The log file is read whole at startup … `MAX_LOG: usize = 8 * 1024 * 1024`".
  - Every record is a hex line verified with SHA-256 by `verify(&text)`.
  - Every provisioning pass that changes something appends one record per package plus a `done` record.
  - `recycle::due` restarts `pkgd`, and the restart repeats the whole verify.
- **Fix sketch:** keep a checkpoint `(count, last_hash, byte_offset)` next to the log and verify only the tail with `verify_from`, which already exists. Or run the verify off the critical path, after the "nothing to provision" signal from #1. Or rotate at a small size.
- **Effort:** S-M. **Impact:** Low-Med (it grows over time). **Confidence:** Med. **Tag:** perf

### 6. Timer polls on the boot and login paths add up to 100-250 ms each
- **Refs:**
  - `user/src/bin/xuid/provisioning.rs:36,89`: `POLL_NS = 250_000_000`, sleeps between `Provisioned` calls.
  - `user/src/bin/init/home.rs:29,52-54`: asks the kernel every 10 ticks.
  - `user/src/bin/logind/graphical.rs:65,148-150`: the greeter is retried every 200 ms after a logout.
- **What the user sees:**
  - On the first boot after a package change, the desktop can appear up to 250 ms after `pkgd` finished.
  - A USB `/home` mount is noticed up to 100 ms late.
  - The login screen can return up to 200 ms after the last app quit on logout.
- **Evidence:** AGENTS.md says "Never poll on a timer". In each case an event already exists: `pkgd` publishes `system/events/pkg/provision`, and `init` knows when logout apps exit.
- **Fix sketch:**
  - `xuid` subscribes to the provision topic.
  - `init` sends `logind` a doorbell or topic message when the logout's apps are gone.
  - The kernel `SETTLE` state changing could wake `init`, which needs a doorbell; that one is M effort.
- **Effort:** S each (M for the kernel doorbell). **Impact:** Low. **Confidence:** High. **Tag:** perf / cleanup

### 7. The desktop boot-time numbers in `docs/perf/boot-time.md` are out of date
- **Refs:** `docs/perf/boot-time.md:63-80`. Per `git log`, the doc's desktop rows date from `cad0801a5` (2026-10-04). The `pkgd` provisioning gate in `xuid` came a day later in `0b7f180cd` (2026-10-05). I did not check exactly when the `keyd` Argon2 self-test, `reconcile` and the audit verify landed.
- **What the user sees:** nothing directly, but there is no current baseline, so regressions like #1 and #2 go unmeasured.
- **Fix sketch:** re-run `tools/bench/boot_time.py --need shell_ready,terminal_ready` on an autologin desktop image and add a row for when the greeter is up. Also add the `INIT:READY name=… ticks=…` lines (`init/ready.rs:65-70`) to the bench output, so each service's time to ready is tracked.
- **Effort:** S. **Impact:** Low (it enables the other fixes). **Confidence:** High. **Tag:** cleanup

### Checked and fine (no finding)
- Kernel init: the PIT calibration takes about 10 ms, the PCI walk follows bridges only, and the frame allocator is lazy.
- `init` evidence args are dropped on desktop images (`service.rs:134-139`).
- Readiness is event-driven, with a 5 s cap per service.
- Core packages are skipped when the stamp is unchanged (`provision::up_to_date`).
- The icon theme lookup lists directories once per process, over 736 files and about 52 directories: cheap.
- Shutdown is stepped by dependency order and waits only for real exits; timeouts fire only for a program that ignores its stop.
- A typed login costs one Argon2 derivation (1 MiB, t=3): fine.

### What I could not check
I measured no real timings, so every ms figure above is an estimate. Whether `reconcile` in #1 costs tens or hundreds of ms needs a boot with `PKGD:RECONCILE:PASS` timestamps next to `XUID:PROVISION:DONE`. I did not trace the greeter's own startup, the full `elevd`/`accountsd` login path, `gpud`/`intelgfx` bring-up, or how long the kernel's ext2 `sync_all` takes at power-off with a large dirty cache.

Unrelated to boot but seen while reading: LazyShell's desktop runs a 30 ms timer tick that polls (`xui-app/src/shell/desktop.rs:33`), which belongs to whoever is auditing idle cost.