# The Messenger round-trip regression (2026-12)

`docs/perf/history.md` showed the in-kernel round trip (`ipc_rt`) going from
0.3-0.4 us to 1.1 us, msgbench's round trip (`msg_rt`) from 5.4 to 9.9 us and
its one-way throughput from 851k to 374k messages/s between the "objects" row
(Messenger core M3, October 9) and the "client API plan" row (November 12).
This page records the bisect, the cause found, the fix and what is left.

## Method

- `python tools/perf/run.py --no-build --image <copy>`: WHPX, one CPU, the
  same flags for every image; no `--label`.
- Every image built as `run.py` builds it (`LAZYOS_DESKTOP=1 LAZYOS_NET=1
  LAZYOS_PERF=1 LAZYOS_AUTOLOGIN=user LAZYOS_SMP=0`, `tools/xui/build.py`
  first) with `LAZYOS_RESET_OS=1`, copied out before its first boot; each run
  boots a fresh copy of that pristine image. Old commits were built in
  detached worktrees and measured with today's `run.py`.
- Sides alternated, three runs each. The host was shared with other agents'
  builds and QEMU runs; a run waited for no other QEMU before it started, but
  several still overlapped one. `ipc_rt` (interrupts off, no context switch)
  barely moves under that load; `msg_rt` does, by a microsecond or more.
- Per-phase cycle counts came from a temporary `rdtsc` probe around
  `begin_call`, `recv`, `reply` and `await_reply` in `kernel/src/perf/ipcbench.rs`
  and inside them (not committed), averaged over the rounds under 8000 cycles.

## Bisect

The history rows bracket two ranges: objects (`39cd93545`) to S8.3b
(`28dfc0b99`, 0.7 us) and S8.3b to the client API plan (`29d001ed8`,
1.1 us). Rebuilt today, the endpoints reproduce:

| Image | ipc_rt p50 (us) | msg_rt p50 (us) | msgs/s |
|---|---|---|---|
| `39cd93545` objects | 0.3, 0.3 | 5.0, 6.9* | 892k, 857k* |
| `28dfc0b99` S8.3b | 0.7, 1.0* | 7.0, 9.6* | 438k, 493k* |
| `29d001ed8` client API plan | 1.1 | 7.0 | 358k |
| `65d0b411c` main (branch point) | 0.7, 0.7, 1.1, 1.1 | 5.9, 6.9, 6.9, 7.0 | 345k, 494k, 539k, 509k |

`*`: another QEMU overlapped the run.

The probe on main put 1258 of the ~3060 cycles of a round trip in one line of
`begin_call`, `hand_off_to(wake_partner(receivers.iter()))`, with an empty
`receivers`: `WaiterSet::iter` tested every one of `task::MAX_TASKS` slots
(`(0..MAX_TASKS).filter(...)`). That pointed at the commit that raised
`MAX_TASKS` from 256 to 1024, `2310b7138` (WebKit prerequisites, #774,
October 12), whose first parent is `2bf399b09`:

| Image | ipc_rt p50 (us) | msg_rt p50 (us) | msgs/s |
|---|---|---|---|
| `2bf399b09` (parent) | 0.4, 0.4, 0.4 | 4.7, 4.2*, 5.2 | 745k, 843k*, 832k |
| `2310b7138` (1024 tasks) | 1.0*, 0.6*, 0.6, 0.6*, 0.6, 0.6 | 6.8*, 5.7*, 6.4, 6.2*, 6.4, 5.8 | 431k*, 539k*, 490k, 576k*, 543k, 579k |
| `2310b7138` with `MAX_TASKS = 256` | 0.3*, 0.3, 0.3 | 7.0*, 5.3, 4.1 | 560k*, 837k, 817k |

Putting `MAX_TASKS` back to 256 on `2310b7138` alone gives back the parent's
numbers: the step is the table size, nothing else in that commit.

## Cause 1: the waiter set walked every task slot

`WaiterSet` (P6.3, `16eec0954`) is a bitmap of the tasks parked in `recv` on
an endpoint. Its `iter` filtered `0..MAX_TASKS` and tested each bit, so every
wake from a send, a call or a close cost one test per task slot whether or
not anybody was parked (usually nobody is: the callee is running, or the set
holds one slot). At 256 slots that was cheap; at 1024 it was about 1200
cycles (0.3 us at this host's ~3.9 GHz) per send and per call, inside the
syscall with interrupts off. A msgbench burst of 32 sends paid it 32 times,
which is most of the halved throughput.

`kernel/src/task/slotmask.rs` already had the right walk for the scheduler's
run queues (`TakenSlots::iter`: one `trailing_zeros` per set bit). The fix
moves that walk into `slotmask::set_bits` and uses it in `WaiterSet::iter`.
The same commit turns the `WAIT_FD` watcher flags (`FD_WATCHERS`, an array of
1024 booleans) into a `SlotMask`. That is a cleanup, not part of the
measured gain. `wake_fd_watchers` scanned the array only while
`FD_WATCHING > 0`, that is while some task sat in a `wait_any` on a
descriptor, and only when it was called: from `notify_poll`, or from an
endpoint ring while an endpoint descriptor was open. The probe on main saw
one such watcher but no endpoint descriptor open, so the Messenger round
trip never reached the scan.

Probe, cycles per round trip on main and with the fix (one run each):

| Phase | main | fixed |
|---|---|---|
| `begin_call` | 1825 | 611 |
| of which the wake of `receivers` | 1258 | 54 |
| `recv` | 306 | 305 |
| `reply` | 474 | 478 |
| `await_reply` | 458 | 461 |

With that fix alone `ipc_rt` was back at 0.3 us, but `msg_rt` still sat
about 0.9 us above the same tree built with `MAX_TASKS = 256`:

| Image | ipc_rt p50 (us) | msg_rt p50 (us) | msgs/s |
|---|---|---|---|
| main + cause 1 fixed | 0.3*, 0.5, 0.3*, 0.3, 0.3, 0.4 | 7.4*, 6.5, 7.7*, 6.5, 6.6, 6.5 | 505k*, 641k, 646k*, 662k, 569k, 676k |
| the same, `MAX_TASKS = 256` | 0.3, 0.3, 0.3 | 5.7, 5.6, 5.6 | 650k, 851k, 834k |

## Cause 2: the signal sweep walked every task slot

`ipc_rt` has no context switch; `msg_rt` has two per round trip. A second
probe (sums of cycles per syscall and per scheduler entry, diffed over the
two reports around msgbench) put the gap in `schedule()`: 5.6-5.9k cycles
per entry at 1024 slots against 4.4-4.6k at 256, about 1200 cycles, twice
per round trip. Split by phase, the signal sweep (`signal::sweep`, run on
every scheduler entry) cost 1285-1358 cycles at 1024 and 674-787 at 256;
no other phase moved with the table size.

The sweep collects the threads with a deliverable signal into a
`SlotList`, a bitmap since #774 shrank it from a `[usize; MAX_TASKS]` to
keep the kernel stack small, and then walks it. `SlotList::iter` tested all
64 bits of every word: 1024 tests per scheduler entry with the list nearly
always empty. It now walks with `slotmask::set_bits` too, and the sweep
phase fell to 694-861 cycles at 1024 slots (the 256-slot figure, on a host
that was busy with builds at the time).

## Fix and before/after

The two fixes together (`set_bits` in `WaiterSet::iter`, the `FD_WATCHERS`
mask and `SlotList::iter`) against main and against cause 1 fixed alone,
six alternated runs each. Other agents' builds ran during 17 of these 18
runs, which pushed every side's `msg_rt` to 6-10 us:

| Image | ipc_rt p50 (us) | msg_rt p50 (us) | msgs/s |
|---|---|---|---|
| main `65d0b411c` | 1.1, 1.1, 0.7*, 0.7, 1.1*, 0.7 | 9.7, 8.2, 7.0*, 7.0, 9.9*, 9.7 | 349k, 458k, 488k*, 513k, 362k*, 387k |
| main + cause 1 fixed | 0.5, 0.5*, 0.3, 0.3*, 0.3*, 0.5 | 9.2, 9.2*, 9.3, 5.4*, 6.9*, 9.3 | 599k, 538k*, 478k, 486k*, 533k*, 492k |
| main + both fixes | 0.5, 0.3, 0.5, 0.3*, 0.3*, 0.5 | 8.6, 8.7, 6.7, 8.5*, 6.1*, 8.6 | 451k, 490k, 484k, 506k*, 629k*, 466k |

`*`: another QEMU overlapped the run as well.

`ipc_rt` is back at the pre-regression 0.3-0.5 us on every fixed run, and
throughput is up on the fixed sides. Under this load `msg_rt` cannot resolve
the 0.6 us that cause 2 is worth: the evidence for it is the cycle probe
above, which counts the scheduler's own cycles and is not inflated by host
load the way a wall-clock round trip is. The quiet-host runs before the load
(cause 1 fixed: 6.5-6.6 us; `MAX_TASKS = 256`: 5.6-5.7 us) bound what is
left to gain.

## What is left

- Confirm cause 2 end to end on a quiet host: three alternated runs of main
  + both fixes against the same tree with `MAX_TASKS = 256`. They should
  match within noise.
- Range B (`28dfc0b99` to `29d001ed8` to main) showed no distinct step.
  `ipc_rt` is bimodal per boot there (0.7 or 1.1 us; 0.3 or 0.5 with the
  fixes), which explains the history rows' 0.7 vs 1.1 without another
  cause.
- The scheduler entry is still about 4.4k cycles at 256 slots: the sweep
  (about 700, most of it the signal tables' two locks and the process scan),
  `resume` (about 1400, the address-space switch) and the 1 KiB
  `[SweepFinish; SWEEP_BATCH]` the sweep zeroes on every entry. None of it
  scales with the table, so none of it is part of this regression; it is
  where a scheduler-cost pass would look next.
- Other whole-table walks remain (`tgid_of`, the signal `control`/`send`
  loops, `guard::new_window`, `quota::cpu::reset`, `children_of`). They run
  per signal, per window or per report, not per message, so they were left
  alone.

## Gate

`tools/perf/run.py --max-ipc-rt-p50-us 0.6 --max-msg-rt-p50-us 10`
(`tools/perf/gate.py`) fails a run whose medians are over the limits, under
KVM or WHPX only. Both limits are advisory. The `ipc_rt` one is tight on
purpose: fixed runs give 0.3-0.5 us and the regressed value was 0.7 us, so
one bimodal boot or a busy host can trip it; re-run before believing a
failure. It is not in CI: GitHub's hosted runners give no stable
hardware-accelerated timing (shared hosts, no WHPX, KVM only on some runner
classes, and even on this workstation `msg_rt` moves by 1-2 us when another
VM runs). `ipc_rt` is the steadier of the two (interrupts off, no context
switch) and caught this regression on its own: 0.3-0.5 us fixed, 0.7-1.1 us
regressed. A deterministic CI gate would need a cost that does not depend on
the host: `ipc_rt` under TCG with `-icount shift=0,sleep=off`, where the TSC
follows the instruction count, is the candidate (a kernel-tests leg running
the same echo loop and failing over an instruction budget); it was not built.
