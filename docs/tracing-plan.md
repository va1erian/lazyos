# Tracing plan: one evidence API instead of ad hoc prints

Status: T0 to T3 are built: the inventory and lint, `libs/tracefmt`, the kernel
sink, the no_std services (`user::trace`) and the std apps (`xui_app::trace`).
What is left of T4: the ad hoc baseline is at 68 sites in 26 files (the portable
crates under `xui-app/crates/` report through `xui_host::report!` instead), so
the lint still runs as a ratchet and `--enforce` is not on; `run_demo.py` has no
`--no-trace`/`--trace-mask` flag and the GUI no Tracing control (the build
switches below work); the untraced-boot CI job (`tools/trace/untraced_judge.py`)
does not exist. T5 is not built. The usage rules agents follow are in
[`agents/tracing.md`](agents/tracing.md); this document keeps the design.

Where the build differs from the first design, which the text below already
reflects:

- The mask has 128 bits (two words): the catalogue has well over 100 channels.
  `sysinfo` carries the two words; `dbgd`'s `sysinfo` lists the names as
  `trace_channels`. The mask is read once per program through the
  `system_stats` op `TRACE_MASK` (16 bytes), not the full snapshot.
- A channel can be **opt-in**: `label` is not in the default mask, so
  `LAZYOS_TRACE=1` alone does not print every refusal; `LAZYOS_LABEL_TRACE=1`
  adds it (`default,label`). `trace.mask=` accepts `default`, `all` and `none`.
- `LAZYOS_TRACE` defaults on; `LAZYOS_TRACE=0` compiles the macros out, and the
  `LAZYOS_LABEL_TRACE`, `LAZYOS_USB_TRACE` and `LAZYOS_UI_PROBE` switches imply
  it back on.
- A channel budget is per channel, and only `label` is limited that way. A tag
  that can loop (`UI:STALL`, `USBD:DIAG`) uses `trace::within` with its own
  `Budget`, because a channel-wide limit would have dropped `UI:RECT` rows or
  boot evidence.
- A line longer than `LINE_MAX` (512) is cut and ends in `...`. `probe::rect`
  and `widget` use `line!`, not `event!`, so `name=<free text>` stays unquoted.
  A panic report is a class 2 diagnostic: the hook writes `PANIC:FAIL` and
  `PANIC:BT` lines whatever the switch and the mask say.
- `SCHED:GUARD:DEMOTED` stays a `serial_println!` (class 2), `KLOGOP:` is the
  klog suite's own marker, and `MCP:FABRIC_STATS:` / `MCP:TASK_SNAPSHOT:` are
  data (JSON longer than a trace line) and stay plain writes, exempt in
  `check_adhoc.py`, which also greps the arguments of the channels that carry
  a secret (`LOGIN`, `GREETER`, `KEYD`, `ELEVD`, `SMB`, `ACCOUNTS`).
- The CI ratchet (`check_adhoc.py --ratchet`, `tools/trace/adhoc_baseline.json`)
  started early: a new file, or a file with more ad hoc prints than its entry,
  fails, and a file that improved must lower its entry.

## 1. Why

Every harness in this repository judges the OS by serial lines
(`INIT:AUTOSTART:PASS app=...`, `WRITER:SAVE:PASS`, `TEST:<name>:PASS`,
`UI:RECT x= y= ...`), and `dbgd` ([`dbgd.md`](dbgd.md)) serves the same lines to
a person or an agent as records (`tag`, `fields`, `text`). The lines are the
product's test and inspection surface, so they need one owner. Emitted as ad
hoc prints they had no off switch (a release image carried and printed all of
them), three output paths (an app started from a Terminal window printed to a
pty and never reached serial or `dbgd`'s program-output ring; `writeln!` sends
the text and the newline as two writes that another task's line can split),
two line formats by accident, and no catalogue of channels, so nothing to
grep or lint.

## 2. Goal

One `trace` API with three thin implementations (kernel, no_std user, std),
compiled in by default (cfg `lazyos_trace`) and compiled out by
`LAZYOS_TRACE=0`, with the wire format unchanged so that `qemu_session.py`,
the judges and `dbgd`'s clients keep working; and one owner of the line
grammar, shared by the emitters and `dbgwire`.

Non-goals: replacing `logd` (the product log, delivered over Messenger,
persisted in `/logs`); replacing `klog` (the boot ring the panic screen,
`dmesg` and `dbgd`'s `log.tail source=kernel` read); changing `TEST:` lines'
meaning; touching the Linux ABI fixtures (they are the programs under test,
not LazyOS code).

## 3. What counts as a trace

Three classes of line exist and must stay apart:

1. **Test evidence** (becomes a trace, compiled out by default in a release
   image): `UP`/`QUIT` markers, `INIT:AUTOSTART:*`, `PKGD:*`, `WRITER:*`,
   `TERM:OUT`, `WEB:LOAD`, `SHELL:TRAY:*`, `SHELL:NOTIFY:*`, `UI:RECT`,
   `UI:STALL`, `LABEL:DENY`, the `PERF:` report lines, `BOOT:PHASE`,
   `USBD:DIAG`.
2. **Diagnostics an operator needs in a normal image** (stays on
   `serial_println!` or `sys::write_str` and the rings, never a trace): the
   limits table, `ext2: ... was not cleanly unmounted`, `IRQOFF:MAX`,
   `EXCEPTION:*`, the `HW:*` verdicts (`dbgd`'s `hw` method reads them from
   the boot log), panics, `init`'s restart notices, `DBGD:READY|OFF`, and
   the `DBGD:AUDIT` trail (`dbgd-plan.md`, "Security": the audit must exist
   in every image that has `dbgd`, whatever its trace switch).
3. **The kernel suite's `TEST:` protocol**: already compiled in only with
   `lazyos_tests`; it goes through the kernel trace sink (so a torn-line fix
   applies to it) but keeps its own switch, because a test image must report
   whether or not tracing is on.

A line that an operator would want on a real PC with no serial port and no
`dbgd` is class 2. When in doubt it is class 1: the trace sink can be
compiled in for a debugging build, a diagnostic cannot be added to a shipped
one. `usbd`'s `USBD:DUMP:*` snapshot is neither: it is a file
(`/transient/usbd.dump`) that `dbgd` serves, and stays as it is.

## 4. The API

### 4.1 Shared core: `libs/tracefmt` (no_std + alloc, no dependencies)

- `Channel`: a `#[repr(u8)]` enum, one variant per program or subsystem,
  named after today's prefixes (`Init`, `Pkgd`, `Shell`, `Writer`, `Ui`,
  `Label`, `Perf`, `Boot`, `Dev`, `Usbd`, `Emusic`, `Quake`, ...).
  `Channel::prefix()` gives the wire prefix, so the catalogue is the enum.
  Mask bit = discriminant (two `u64` words).
- **The line grammar, moved here from `dbgwire::logline`** (its `Line`,
  `parse`, `is_marker`, `MAX_FIELDS`, and the quoting rules for a value with
  spaces). `dbgwire` depends on `tracefmt` and re-exports it, so the emitter
  and the parser cannot drift: a line `tracefmt` builds parses back into the
  same tag and fields, and that round trip is a host test.
- Line builders, pure functions that return into a caller's buffer (the
  kernel has no `String` on some paths): `pass(ch, stage)`,
  `pass_with(ch, stage, detail)`, `fail(ch, stage, detail)`,
  `warn(ch, stage, detail)`, `event(ch, name, &[(key, value)])`. Every
  builder flattens control characters in `detail` so a line is always one
  line (`lazyrad_os::marker::flatten` moves here), and `event` quotes a
  value that holds a space or a quote the way `logline` expects.
- `Mask`: parse `trace.mask=init,pkgd,-shell` / `all` / `none` (the
  `limits.rs` style: tolerant, logged, never fatal), `Mask::allows(ch)`.
- `Budget`: the rate limiter `xui-app/src/stall.rs` built for `UI:STALL`
  (N lines per window per thread, then one `<TAG>:SUPPRESSED n=<count>`
  line), generalized so any channel that can fire from a wedged peer or a
  tight loop (`UI:STALL`, `LABEL:DENY`, `USBD:DIAG`) cannot flood the 64 KiB
  ring the evidence lives in (`dbgd-plan.md`, "why a program-output ring").
- `Sink` trait: `fn write_line(&self, line: &[u8])`, one call per line, the
  contract that a line is never torn. Implemented by each runtime.
- Host tests: line shapes, flattening, quoting, the parse round trip, mask
  parsing, the budget, the catalogue has no duplicate prefix, every prefix
  satisfies `is_marker`. `dbgwire`'s `logline` tests move with the code.

### 4.2 The macros

```rust
trace::pass!(Channel::Writer, "SAVE");                  // WRITER:SAVE:PASS
trace::pass!(Channel::Pdf, "OPEN", "{path}:{pages}");    // PDF:OPEN:PASS:/x.pdf:3
trace::fail!(Channel::Lrplay, "BIND", "{error}");        // LRPLAY:BIND:FAIL:code 2
trace::event!(Channel::Ui, "RECT", x = x, y = y, w = w, h = h, name = name);
                                                         // UI:RECT x=.. y=.. w=.. h=.. name=..
trace::line!(Channel::Perf, "{}", report);               // escape hatch, flattened
trace::enabled!(Channel::Ui)                             // bool: skip the work that feeds a trace
```

With `cfg(lazyos_trace)` off every macro expands to
`if false { let _ = format_args!(...); }`: the arguments stay type-checked
so compiled-out call sites cannot rot, and the optimizer removes them. No
argument is evaluated. `enabled!` is `false`, so code that only exists to
feed a trace (the shell measuring menu rows for `UI:RECT`, the stopwatch
around every Messenger call for `UI:STALL`) disappears too.

With it on, a line is built once, the channel mask is checked first
(`Relaxed` atomic load, no lock), the channel's budget is charged, and the
sink writes the line in one call.

### 4.3 The three sinks, and where `dbgd` reads them

| Runtime | Crate | Sink | Mask source |
|---|---|---|---|
| kernel | `kernel/src/trace.rs` | one `serial::_print` of the whole line under the serial lock; in a `lazyos_dbgd` kernel also `klog::push_program` (see below) | `trace.mask=` in `/boot/lazyos.cfg`, read where `limits` are |
| no_std services | `user/src/trace.rs` | one `sys::write` of the whole line to the terminal (services have no pty) | the kernel's mask, read once through `sysinfo` |
| std apps | `xui_app::trace` (re-exported by `lazyrad-os`, `doom`, `emusic`, `quake`, `srb2kart`, `mail`, `web`) | `/dev/console` opened once per process (`OnceLock`), `write_all` of the whole line; stdout only when the device cannot be opened (a host build) | the same `sysinfo` field |

Both userspace sinks end in the kernel's terminal write, which calls
`serial::mirror`: the bytes go to the serial port and, in a `LAZYOS_DBGD=1`
kernel, to the program-output ring that `log.tail source=programs` serves
(`kernel/src/klog.rs`, `push_program`). So every userspace trace is already
visible to `dbgd` once it stops going to a pty; nothing new is needed on the
kernel side for that, and the std sink is `probe::emit` and `marker::emit`
merged, with the file kept open instead of reopened per line.

**Kernel traces go to the program-output ring, not the boot log.**
`LABEL:DENY`, `PERF:` and `BOOT:PHASE` would otherwise land in `klog`, where a
chatty trace evicts the boot diagnostics `dbgd`'s `hw` and
`log.tail source=kernel` exist to show. The boot log holds class 2, the
program-output ring holds class 1 from every runtime, serial shows both in
order. `TEST:` lines follow the same rule.

`BOOT:PHASE` keeps its TSC and ring in `boot_trace.rs` and only its print
moves. `PERF:` keeps its `lazyos_perf` hooks; its report lines become
`trace::line!(Channel::Perf, ..)` and need both switches. `UI:STALL` keeps
its stopwatches behind `enabled!(Channel::Ui)` and its budget moves to
`tracefmt::Budget`.

### 4.4 Build switches

- `LAZYOS_TRACE` (default on; `0` off) -> cfg `lazyos_trace` in
  `kernel/build.rs`, `user/build.rs`, and `xui-app`/`lazyrad-os`/`doom`/
  `emusic`/`quake` through `tools/xui/build.py` and the package build scripts
  (`RUSTFLAGS --cfg lazyos_trace`).
- `LAZYOS_TRACE_MASK=init,pkgd` -> `trace.mask=` in `lazyos.cfg`
  (`build_support/trace_cfg.rs`, next to `limit.*`). Default `all` plus the
  default-on channels; a misspelt channel fails the build.
- `LAZYOS_LABEL_TRACE=1` (channel `label`), `LAZYOS_USB_TRACE=1` (`usbd`) and
  `LAZYOS_UI_PROBE=1` (`ui`; the marker file stays because
  `qemu_session.py --probe` and the shell's `enabled()` read it at run time)
  imply tracing and add their channel to the mask.
- `LAZYOS_TRACE=0 LAZYOS_DBGD=1` is "inspection of a release image": the
  rings, tasks, devices and files, no evidence lines.
- Not built: `run_demo.py --no-trace` / `--trace-mask LIST` and a *Tracing*
  control on the GUI's Advanced tab (`tools/lazygui/catalog.py`).

**Default.** Tracing is on by default: a hobby OS wants its markers in an
interactive boot. The planned flip to off once every harness sets the switch
explicitly has not happened; what must never happen is a harness that passes
only because the default happened to be on.

## 5. Stages

T0 to T3 each landed as one pull request with `python tools/test/run.py
--accel none` and the harnesses they touched green.

### T0 to T3 (built)

- **T0:** `tools/trace/check_adhoc.py` (the lint, with a self-test) and
  `tools/trace/catalog.py --check` (`docs/trace/channels.md` generated from
  the `Channel` enum, which must be current).
- **T1:** `libs/tracefmt` (`dbgwire::logline` moved in; `dbgwire` re-exports
  it), `kernel/src/trace.rs`, `trace.mask=` parsing next to `limits`, the mask
  in `sysinfo`, the kernel's class-1 lines moved (`DEV:`, `FS:`, `MSG:`,
  `ABI:`, `BOOT:PHASE`, `LABEL:DENY`, `PERF:`, `TEST:`; `EXCEPTION:` and `HW:`
  stay diagnostics), and `trace_suite` (correctness and a soak: racing tasks
  tear no line, masked lines are cheap, an over-budget channel prints one
  `SUPPRESSED` line per window).
- **T2:** `user/src/trace.rs` and the no_std services. `usbd` reads the mask
  instead of an argument, `USBD:DIAG` has a budget, and `DBGD:READY`, `DBGD:OFF`
  and `DBGD:AUDIT` stay diagnostics (§3).
- **T3:** `xui_app::trace` (`pass!`, `fail!`, `warn!`, `event!`, `line!`,
  `print!`, `enabled`, `within`, `Markers`), replacing `probe::emit`, the
  printing of `stall.rs` and `lazyrad_os::marker`; the apps, games, mail and web
  migrated; `tools/xui/new_app.py` writes the calls. `UI:STALL` from an app
  started in the Terminal reaches `dbgctl log --source programs`.

### T4: launchers, CI, enforcement (partly built)

Built: `LAZYOS_DBGD=1` and the old switches imply tracing, and AGENTS.md makes
the API mandatory. Open:

- `run_demo.py --no-trace` / `--trace-mask` and the GUI control, with catalog
  tests.
- A CI job that builds a `LAZYOS_TRACE=0 LAZYOS_DESKTOP=1 LAZYOS_NETD=1
  LAZYOS_DBGD=1` image, boots it to the greeter and runs
  `tools/trace/untraced_judge.py`: the boot reaches `init`'s class-2 "session
  up" diagnostic, `dbgd` answers `log.tail` for both sources, the serial log and
  the program ring contain no channel prefix, and the boot log still has every
  `HW:` verdict and `DBGD:AUDIT` (a compiled-out trace must not silently break a
  boot or an inspection).
- `check_adhoc.py --enforce` in CI once the baseline reaches zero, replacing
  the ratchet.
- Flip the default per §4.4 once that job is green.

### T5 (later): a trace ring without `dbgd`

`dbgd` gives a real PC its evidence over the network (§4.3). A box with neither
serial nor network is the remaining case: the
program-output ring could be compiled in by `LAZYOS_TRACE=1` alone (`lazyos_dbgd` allocates it today) and read back by `syslog(2)` with a new facility
so BusyBox `dmesg` or a `tracectl dump` shows it on screen. Not needed for
anything above.

## 6. Decisions

1. **Default on** (§4.4), to flip off after T4's CI job exists, with
   `run_demo.py` and `--dbgd` keeping it on.
2. **Mask at build time only.** `trace.mask=` is read once at boot; no
   runtime toggling, no Messenger interface (tracing must work before
   `messengerd` and must not cost an IPC round trip). A `dbgd` control
   method (`trace.mask`, v2 tier) can come later if a harness needs it.
3. **One enum for all channels** rather than per-crate registration: a
   trace from a package app (`org.lazy.doom`) uses a channel the kernel
   knows, so the catalogue stays complete and a stray prefix is a compile
   error. Packages not in this repository can use `Channel::App` with their
   own second field.
4. **Keep the wire format**, and make `tracefmt` its single owner.
   `dbgwire::logline` moves rather than being duplicated, so a format
   revision later (timestamps, task ids) is one change that both the
   emitters and `dbgd`'s clients see.
5. **Kernel traces in the program ring** (§4.3). The alternative, a third
   ring for kernel traces, costs 64 KiB more and a new `log.tail` source for
   no reader that wants them apart from the services' lines.

## 7. Risks

- **Timing.** A marker's console write is a scheduling point (and in a
  `dbgd` kernel, a ring push with interrupts off). Compiling hundreds of them
  out can expose a race a session never saw. T4's untraced boot job and the
  kernel soak exist for this; a hang found there is a real bug to fix, not
  a reason to leave the trace on.
- **The Terminal pty.** `TERM:OUT` is the Terminal's own trace; apps started
  from the Terminal reach serial and the ring, which can double a line a
  session gates with `occurrence`.
- **Ring pressure.** Kernel traces and Terminal-started apps all reach the
  64 KiB program ring. The budget, the mask and the
  `lazyos-dbg` skill's existing caveat ("a chatty boot can push early lines
  out") cover it; `dbgd`'s `dropped` count in a stream says when it happened.
- **Secrets.** A trace in a debugging image prints what it is given, and a
  `dbgd` image serves it over the network; review keeps passwords and
  tokens out of `detail` (the `greeter`, `keyd`, `elevd`, `smb` and
  `accounts` channels get a grep in `check_adhoc.py` for `password`,
  `secret`, `token` in trace arguments; `tools/smb/run.py` already scans
  the serial log for the typed password and stays the verdict).
