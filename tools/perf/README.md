# Latency harness

Stage P0 of [`docs/performance-plan.md`](../../docs/performance-plan.md):
one command builds an instrumented desktop, boots it headless, drives it and
writes [`docs/perf/report.md`](../../docs/perf/report.md).

```bash
python tools/perf/run.py                    # build, boot, measure, report
python tools/perf/run.py --no-build         # re-measure the current image
python tools/perf/run.py --label "P1.1"     # also append a row to docs/perf/history.md
python tools/perf/run.py --accel none       # TCG: informative only
python tools/perf/run.py --usb              # the moves through a USB mouse (LAZYOS_USB=1, qemu-xhci, no i8042)
python tools/perf/run.py --smp 4            # four vCPUs and the SMP kernel (LAZYOS_SMP=1): adds PERF:entry
```

The image is built with `LAZYOS_DESKTOP=1 LAZYOS_NET=1 LAZYOS_PERF=1`.
`LAZYOS_PERF=1` sets the kernel cfg `lazyos_perf`, which compiles the hooks in
`kernel/src/perf/`; without it they are empty inline functions. The kernel
prints a `PERF:<metric>:n=.. p50_us=.. p90_us=.. p99_us=.. max_us=.. mean_us=..`
line every 2 s for each metric that changed, and `PERF:irqoff_worst` with the
syscall number of the longest interrupts-off stretch.

| Metric | Start | End | Load |
|---|---|---|---|
| `irq_wake` | device or PS/2 IRQ top half | the task the interrupt woke is scheduled | the host knocks on a port forwarded to the guest's virtio-net card every 50 ms; `netdrv` is the claimant |
| `input_read` | raw input record published (PS/2 IRQ) | `inputd`'s raw-bus poll returns it | 200 single-packet PS/2 mouse moves over QMP, 60 ms apart |
| `input_present` | the same pointer record | the compositor's next `present` returns | the same moves |
| `irqoff` | a syscall enters, or resumes inside itself | it returns, parks or naps | everything the boot and the run do |
| `ipc_rt` | in-kernel `begin_call` | `await_reply` returns (no context switch) | 2000 echoes, once, 15 s after boot |
| `sleep_1ms` | the kernel task asks for a 1 ms sleep | the sleep returns | 200 sleeps, once, 17 s after boot |
| `present` | the display owner's `present` syscall starts | it returns, breaths between chunks included (P3.2) | every frame the compositor shows during the run |
| `present_mpx` | the same | the same, divided by the pixels copied: the table's microseconds are microseconds **per megapixel**, for presents of 64k pixels or more. The cost of the framebuffer copy itself (write-combining on a real PC, RAM under QEMU), comparable between a full frame and a window | frames of 64k pixels or more only (none while only the cursor moves) |
| `sched` | a scheduler entry (tick, park, yield) | it returns the stack to resume | everything the boot and the run do |
| `wake_run` | any task wakes another (not only an interrupt) | the woken task is put on the CPU | everything the boot and the run do |
| `msg_rt` | `msgbench` enters a `Ping` call (user `rdtsc`) | the call returns with the server's reply | 20000 round trips between two user processes, once, 19 s after boot |
| `report` | the kernel starts printing a report | it finished | every report |
| `input_present_rpt` | an `input_present` sample | the same, booked only when a report ran inside it | the moves |
| `usb_input_present` | the xHCI interrupt the kernel posted to `usbd` before it published a pointer record | the compositor's next `present` returns | `--usb`: the same moves through a `usb-mouse` |

With `--smp N` (N > 1) the report also gives the kernel entry lock's contention (`PERF:entry`: how many entries waited for another CPU, the longest wait, the CPUs running tasks, and the wake placement's counts: kicks sent to another CPU, syscall returns that kept a Messenger partner's wake for the grace, and graces missed; `docs/architecture/smp.md`, "The partner grace"), the number each SMP stage after S8.3 is measured against (`docs/smp-plan.md`). The history row's accelerator column says `smpN`.

`--max-ipc-rt-p50-us 0.6 --max-msg-rt-p50-us 10` turns the run into the
Messenger regression gate (`tools/perf/gate.py`, self-test
`python tools/perf/test_gate.py`): it fails when the in-kernel round trip's or
msgbench's median is over its limit, under KVM or WHPX only. The limits are
advisory, and 0.6 us is tight (fixed runs give 0.3-0.5 us, the regression
gave 0.7 us and more): re-run a failure before trusting it. No CI workflow
runs it: GitHub's runners give no stable hardware-accelerated timing, so it is
a local check after a scheduling, wake-path or Messenger change
(`docs/perf/ipc-regression.md`).

`msgbench` (`user/src/bin/msgbench/main.rs`) also prints `msg_tput`: one-way
messages per second (bursts of 32 sends closed by a call) and synchronous
calls per second. The kernel prints `PERF:sched` (per-task running totals of
wakes and runs, every 2 s, `kernel/src/perf/wakeups.rs`) with every report;
the run ends with an 8 s
quiet window (no input, no network traffic) over which the idle desktop's
rate is taken (`idle_ctxsw`, the per-slot counters summed, the P7 exit metric).

A report is several milliseconds of polled serial output (`report`, more
under a hypervisor, where every byte is a VM exit), and the kernel task keeps
the CPU while it prints. So a report that falls due during input waits until
input has been quiet for 200 ms (at most 10 s): the harness must not land in
the latencies it measures. `input_present_rpt` counts the samples a report
still overlapped; it should stay empty.

`input_present` takes the first `present` after `inputd` read the record as
the one that moved the cursor; an unrelated repaint in between would shorten
the sample, never lengthen it.

`usb_input_present` starts at the device interrupt, not at the publish, so
it includes `usbd`'s own delay: the bottom half notes the interrupt it posts
to each claimant (`perf::irq_posted`) and a source's next publish consumes it
(`perf::source_publishing`). Disk read and exec time have their own
harness, `disk.py` (below). TCP throughput has a harness of its own, `python tools/net/bulk.py` (`tools/net/README.md`, results in
[`docs/perf/network.md`](../../docs/perf/network.md)), because its verdict is
what crossed the wire, not a kernel histogram.

## Storage (`disk.py`, stage P5)

```bash
python tools/perf/disk.py                    # build, boot, measure
python tools/perf/disk.py --label "P5.1"     # also append a row to docs/perf/disk.md
python tools/perf/disk.py --no-build         # re-measure the current image
```

Builds an image whose `abi-init` is the `diskbench` fixture
(`tools/abi/fixtures/src/diskbench.rs`, BusyBox beside it, `LAZYOS_PERF=1`,
a fresh OS volume) and boots it headless with no other services. The fixture
writes a 64 MiB file in 1 MiB writes and `fsync`s it, reads it back twice
(twice the size of the largest block cache, so mostly from the device), reads
`/system/bin/busybox` whole five times, spawns `busybox true` 20 times, and
writes 400 files of 24 KiB in 8 directories (a package install's shape). Each
phase checks the bytes it reads. It prints `DISK:<metric>:<value> <unit>`
lines; the runner adds the kernel's `PERF:irqoff` histogram and
`PERF:irqoff_worst` (the longest interrupts-off syscall stretch of the boot
and the run) and writes `docs/perf/disk.json`. Labelled runs append to
[`docs/perf/disk.md`](../../docs/perf/disk.md).

## Idle wakeups (P7)

`python tools/perf/idle.py` boots the desktop (`LAZYOS_DESKTOP=1
LAZYOS_PERF=1`), touches nothing, and reads the kernel's `PERF:sched` lines
(`kernel/src/perf/wakeups.rs`: cumulative per-slot wakes and runs, every 2 s)
over a window after the boot has
settled. It prints, and writes to
[`docs/perf/idle.md`](../../docs/perf/idle.md), the context switches and wakes
per second of every task that had any; `--max-switches 10` fails above the P7
exit target. Use `--no-build` to re-measure the current image.
