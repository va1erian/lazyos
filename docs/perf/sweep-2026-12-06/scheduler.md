## Kernel scheduling and wake paths: findings (static read only)

Most to least important (impact times confidence). Paths are relative to `E:\repos\lazyos\.claude\worktrees\system-performance-sweep-8c6471`.

---

### 1. PCs that use the APIC timer as the tick have no deadline timer, so every sub-tick sleep or park rounds up to the 10 ms tick, including each polled NVMe/AHCI request
- **Tags:** perf. Effort M. Impact High. Confidence: High for the mechanism; Medium for how many machines are affected.
- **Refs:**
  - `kernel/src/arch/timer.rs:14` ("TSC-deadline mode is not used")
  - `kernel/src/arch/timer.rs:259-279`: `event_timer::init` runs only in the `if !info.lapic` branch.
  - `kernel/src/arch/event_timer.rs:12-15`
  - `kernel/src/arch/event_timer.rs:135-138` (`program` returns when `rate == 0`)
  - `kernel/src/block/iowait.rs:13-19,50-51,128-146`
  - `kernel/src/block/nvme.rs:1-2,334`
  - `kernel/src/block/ahci.rs:427`
  - `kernel/src/task/relax.rs:33-37`
- **What the user sees:** this affects real Intel boxes where the PIT is clock-gated. `docs/n150-driver-plan.md:27` and `docs/real-pc-boot-plan.md:42` say that is the common case since about 2019. On those boxes, these all wait up to a whole tick:
  - `nanosleep`, poll/epoll/futex timeouts, and timer-based frame pacing.
  - Every `YieldMutex` contender park (`PARK_NS` = 200 µs).
  - Every disk I/O park. NVMe and AHCI are polled: the waiter parks for 20-250 µs slices and checks the ring again. Nothing notifies it.

  On an otherwise idle CPU, each NVMe/AHCI read that is not finished at its first look costs up to 10 ms (about 5 ms on average) instead of about 50 µs. App launch, boot from disk, font and config loads all slow down roughly 100×, and frames paced by sleeping jitter by up to 10 ms.
- **Evidence:** event_timer.rs:12-15 says that with the APIC timer as the tick, "deadlines are honoured at ticks as before: 10 ms resolution". iowait.rs:18 says "The one-shot APIC deadline timer (P2) makes those deadlines tens of microseconds exact." `docs/compat/alderlake/03-cpuinfo.txt` lists `tsc_deadline_timer`, so the hardware to fix this is there.
- **Fix sketch:** when CPUID.1:ECX[24] is present, run the APIC in TSC-deadline mode (`IA32_TSC_DEADLINE`, MSR 0x6E0). Emulate the 100 Hz tick as the next periodic deadline and program `min(next tick, next task deadline)`. This also lets idle go tickless later. Fallback: one-shot APIC mode that re-arms the tick by hand, or an HPET comparator.
- **To confirm:** read `HW:TIMER:` in the boot log of the real boxes (dbgd).

### 2. Every `epoll_wait` waiter is woken by every pipe, socket, pty, eventfd or endpoint event in the system, and each wake re-polls its whole interest list
- **Tags:** perf. Effort S-M. Impact High. Confidence High.
- **Refs:**
  - `kernel/src/process/linux/epoll.rs:188-194`: waits with `task::wait_poll_ns`.
  - `kernel/src/task/pollwait.rs:108-112`: `wait_any_ns` resets interest to `Interest::NONE`, meaning "all".
  - `kernel/src/task/pollwait.rs:131-143` (`notify_poll_key`)
  - `kernel/src/ipc/epoll.rs:296-336`: `ready()` clones the interest `Vec` and calls `poll_gen` on every target. It bypasses `fd_poll`, so no keys are recorded.
  - Unkeyed `notify_poll()` callers: `kernel/src/ipc/eventfd.rs:73,102`, `kernel/src/ipc/unix.rs:94`, `kernel/src/ipc/inet/sock.rs:342`.
  - `kernel/src/task/wait.rs:163-176`: `notify` uses `waiters.remove(0)` in a loop, O(n²).
- **What the user sees:** xui apps park their window on an epoll set (`docs/lazyweb-performance-plan.md:694`), and WebKit/webd threads use epoll too. So any keystroke into a pty, any webd IPC message or any eventfd doorbell wakes every open app's event loop and every webd loop thread. Each one context-switches in, allocates and re-scans, then parks again.
  - Cost grows with the number of open windows.
  - It likely contributes to idle wakeups: the report shows 124 ctxsw/s idle, up from 42-47 at S8.4a in `docs/perf/history.md`.
  - It adds latency and contention under load (LazyWeb+).
- **Evidence:** the pollwait.rs module doc says epoll "waits with no interest recorded, which is *all*".
- **Fix sketch:** give each `Epoll` instance its own `WaitQueue`. Register it as a watcher on each target's poll key at `EPOLL_CTL_ADD`, and have `notify_poll_key` / per-object notifies wake only the epolls that watch that key, as Linux's `ep_poll_callback` does. A cheaper first step: call `scan_begin()` and record `poll_keys()` inside `Epoll::ready`, raise `MAX_KEYS`, and park with `wait_keyed_ns`. Also give eventfd, unix listeners and inet sockets a key (the object pointer) so their events stop being "wake all".

### 3. Lock contenders and disk waiters poll on a timer instead of being woken
- **Tags:** perf. Effort M. Impact Med-High. Confidence High.
- **Refs:**
  - `kernel/src/task/relax.rs:33-37,80-96`: a contender parks for `PARK_NS` on a deadline with no queue, and nobody notifies it.
  - `kernel/src/task/yieldlock.rs:126-170`: `lock` loops on `relax()`; release (the guard drop) wakes nobody.
  - `kernel/src/block/iowait.rs:40-46` ("Nothing notifies it").
- **Which locks:** `FS` ("vfs") and `ABI_FS` (`kernel/src/fs/mod.rs:88,93`), the ext2 gate (`kernel/src/fs/ext2/volio.rs:153`), and the nvme/ahci/ata device locks.
- **What the user sees:** the VFS mount-table lock is held across FUSE requests and block waits (`kernel/src/fs/fuse/mod.rs:31-38`). While it is held, every other task's open/stat polls every 200 µs, or every 10 ms on machines from finding 1, and each poll costs a park, a wake and two switches. After release, the next waiter takes the lock only at its next poll, so convoys form. This matches the history of #940 and the "box ext2 stall" (scroll stalls behind the `/home` gate).
- **Evidence:** relax.rs:33-35: "the one-shot deadline timer makes this exact". There is no wake-on-unlock anywhere in yieldlock.rs.
- **Fix sketch:**
  - Give `YieldMutex` a `WaitQueue`. Contenders `wait_ns` on it, keeping the `PARK_NS` deadline only as a backstop. `YieldGuard::drop` calls `notify_one` (or a fair hand-off to the oldest waiter) when the waiting count is above zero.
  - Disk: enable completion interrupts (MSI for NVMe/AHCI) and notify `WAITERS` from them. Until then, finding 1's fix bounds the damage.

### 4. Interrupt work deferred during a long native syscall waits for the next tick, not for the syscall's return
- **Tags:** perf. Effort S. Impact Med. Confidence High for the mechanism; Medium for how often it bites.
- **Refs:**
  - `kernel/src/arch/irq_window.rs:16-31`
  - `kernel/src/arch/event_timer.rs:181-188`: inside a window the handler clears `ARMED` and returns, so expiry waits for "the next ordinary tick".
  - `kernel/src/arch/idt.rs:474-476,491-493`: PS/2 bytes are only collected inside a window.
  - `kernel/src/task/schedule.rs:251-252`: `ps2::dispatch` (decoding) runs only on a tick.
  - `kernel/src/process/gate.rs:112` vs `:195-204`: the native gate runs `dev::intx::service()` on entry only. The Linux stub does run it on return (`kernel/src/task/preempt.rs:376`).
- **What the user sees:** during heavy file I/O (package install, ext2 commit, fsync), all of these slip up to one more tick (10 ms) after the syscall ends:
  - a sleeper whose deadline fell inside the syscall;
  - a device interrupt latched in a window (NIC, USB/xHCI driver bottom half);
  - PS/2 keys and mouse bytes drained by the many `ps2::service()` calls in ext2/iowait.

  So there is extra input and wake latency exactly when the system is already busy.
- **Fix sketch:** have window handlers (deadline timer, device latch, i8042 collect) set a per-CPU "deferred" flag. On native syscall exit, before `syscall_return_point()`, if the flag is set, run `dev::intx::service()`, `ps2::dispatch()` and `task::expire_due()`. The Linux return path already does the first one; add the other two there as well.

### 5. Lock contention in a long syscall polls; tick-driven re-selection overcharges the running task (minor accounting)
- **Tags:** perf/cleanup. Effort S. Impact Low. Confidence Medium.
- **Refs:** `kernel/src/task/schedule.rs:165-180`.
- **What happens:** on a voluntary entry (preempt point, kick IPI, deferred-due) where `select_next` picks `cur` again, `charge(cur)` adds a full stride and resets `selected_at` without refunding the previous open charge. The refund only runs when `next != cur`. `kick.rs` already notes this case: "the kick would re-select the running task and charge it a quantum for nothing".
- **What the user sees:** under SMP, a CPU-bound task falls behind its fair share after spurious kicks. It is not visible on one CPU.
- **Fix:** when `next == cur` on a non-tick entry, refund the old charge before re-charging, or skip the re-charge.

### 6. Every futex wait return locks all 64 buckets
- **Tags:** perf. Effort S. Impact Low. Confidence High.
- **Refs:** `kernel/src/process/linux/futex_queue.rs:84-90,98-102`.
- **What happens:** `remove_slot` runs on every return, including `Woken`, where the wake has already removed the entry. That is 64 lock/unlock/retain passes per mutex handoff in WebKit/pthread-heavy code, a few µs each time.
- **Fix:** on `Woken`, skip it (or only check the key's bucket), and track requeues with a per-slot flag.

---

**Lead, not a finding:** `docs/perf/report.md` shows `sleep_1ms` p99 at 2777 µs and `irq_wake` / `wake_run` max at about 35 ms on one CPU, and idle ctxsw/s went from 47 to 124 between S8.4a and "client API plan". Findings 2 and 4 are plausible contributors, but I could not attribute them without a run. `docs/perf/idle.md` (2026-10-04) is stale and should be regenerated to name the tasks causing the 124/s.

**What I could not check:**
- I ran no builds or boots, so I don't know which real boxes actually report `HW:TIMER:lapic` (finding 1's prevalence), and the share of wakeups caused by the epoll herd is unmeasured.
- I did not read the xui/webd user-space event loops (pinned external crate) to confirm how frames are paced.
- I skipped the SMP entry lock (it serialises the whole kernel, a known design point) and the `dev::intx` driver bottom-half internals beyond the gate paths.
