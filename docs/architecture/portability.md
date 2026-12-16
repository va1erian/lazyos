# Portability: what is behind a seam today

**What it is.** The as-built record of uncoupling LazyOS from x86-64. The
design, the seams and the stage order are in
[`../arch-abstraction-plan.md`](../arch-abstraction-plan.md); this page says
what the tree looks like now and is updated by each stage.

**Stage reached: A1 (thin, wide seams).** The x86-64 and PC code has a
home, a lint counts what is still outside it, and the interrupt mask, the
cycle counter, CPU-local state, the hardware random source and the
interrupt windows are neutral interfaces (below).

## The seams so far

Each is a module of the backend, re-exported by the facade, made of free
functions marked `#[inline(always)]`, so a call costs what the instruction
costs. Neutral code names only these, never the instruction or the
`x86_64` crate.

| Seam | Interface | x86-64 | Replaced |
|---|---|---|---|
| S1 interrupt mask | `arch::irq::{disable, enable, enabled, without, save -> Saved, restore, wait, halt}`; `unsafe take_pending` for the window | `cli`, `sti`, `RFLAGS.IF`, `sti; hlt`, `hlt`, `sti; nop; cli` | about 180 calls of `x86_64::instructions::interrupts` and `hlt` in 74 files; four hand-written save/restore pairs became `save`/`restore` |
| S2 time | `arch::time::{cycles, cycles_per_tick, cycles_to_ns, tsc_ns, monotonic_ns, resolution_ns, missed_ticks, resync}`; `platform::{wall_clock, set_wall_clock}` | `rdtsc`, the calibration and catch-up of the old `arch::clock`; the CMOS clock | `arch::clock` (renamed), the private `rdtsc` helpers outside the backend and `perf::rdtsc`, about 45 `_rdtsc` calls; `wallclock.rs`'s direct `platform::rtc` calls |
| S3 CPU-local | `arch::cpu::{local() -> &Cpu, id(), area(i), MAX_CPUS}` | one `gs:[0]` load | `arch::percpu::current()` and friends outside the backend |
| S14 hardware random | `arch::cpu::hw_random() -> Option<u64>` | `RDSEED`, then `RDRAND`, `CPUID` asked once | the `CPUID`/`RDRAND`/`RDSEED` code in `entropy.rs` |
| S4 windows | `kernel/src/latency/{window, irqoff}` (neutral); `platform::window_poll()` | the PC drains the i8042 (`input::ps2::service`); the window tick is `arch/x86_64/window_tick.rs` | `arch::irq_window`, `arch::irqoff` |

What is not neutral yet, and why:

- `Cpu` itself is still the x86 per-CPU area. Neutral code reads its
  neutral fields (`current`, `preempt`, `window`, `irqoff`, `entry_halt`,
  `ipi`); the x86 ones stay where they are until the stage that owns them:
  `cr3` (the address space, A3), `syscall` and the `OFF_*` offsets the entry
  asm uses (A4), the TSS, GDT and stacks (private to the backend already).
  `task/switch.rs` still names `percpu::OFF_WINDOW_OPEN` from its asm; it
  moves under `arch/x86_64/` with the rest of the entry code in A4.
- `cycles_per_tick` is the counter's frequency as the kernel uses it (one
  100 Hz tick), not a separate `frequency()`: about 35 callers turn it into
  a spin bound, and every backend has a counter with a known rate.
- `cpu::features()` of the plan is not there: the remaining `CPUID` users
  are the x86 mechanism itself (`mem/wc.rs`'s PAT and `mem/mmio.rs`'s
  physical width, A6), `/proc/cpuinfo` (A5) and two x86-only tests. A neutral
  feature set comes when a neutral caller needs one.
- The tick still goes to the window through a `#[no_mangle]` symbol the x86
  timer stub calls; the window code itself has no x86 left.

### The contract suite

`kernel/src/tests/arch_contract/` holds what every backend must pass, with
neutral calls only: nested `save`/`restore` and `without` from both mask
states and from the timer interrupt (the tick runs a probe through
`task::harness::note_tick_locks`), `wait` returning with interrupts on, a
soak of 1.1 million nested passes; the cycle counter never going back, its
calibration agreeing with the tick over five ticks, 100,000 monotonic reads;
`local()` being `area(id())`; and the hardware random source answering
always or never, with words that differ. Run it with
`LAZYOS_TEST_FILTER=arch_ python tools/test/run.py --accel none`.

## The two directories

| Tree | Holds | Named by the rest of the kernel as |
|---|---|---|
| `kernel/src/arch/x86_64/` | The CPU: descriptor tables, exceptions and interrupt stubs, the local APIC and I/O APIC, the tick and deadline timers, TSC clock, per-CPU state, SMP bring-up, the Linux `syscall` gate, port I/O | `crate::arch::<module>` |
| `kernel/src/platform/pc/` | The board: the 8259 (`pic`), the 8254 as boot evidence (`pit`), the CMOS clock (`rtc`), the lock-free 16550 writer (`raw_serial`), the ACPI tables (`acpi_tables`), the ACPI PM timer and HPET (`refclock`) | `crate::platform::<module>` |

`kernel/src/arch/mod.rs` and `kernel/src/platform/mod.rs` are facades: each
builds one backend, chosen by `cfg(target_arch)`, and re-exports its modules.
Code outside a backend never writes the backend's own path
(`crate::arch::x86_64::..`, `crate::platform::pc::..`); the lint counts that
as a leak. A `pub(in ..)` visibility is the one place the real path must be
written, because visibility paths do not follow re-exports, and that is only
legal inside the backend anyway.

The split between the two is by what would change: `arch/` changes with the
CPU, `platform/` with the board. It is not finished. Still under
`arch/x86_64/` although they are the PC's: the I/O APIC routing in `irqchip`
and `ioapic` (it reads the MADT), the channel-2 TSC calibration in `clock`,
and port I/O itself (`io`, `string_io`), which drivers all over the kernel
call. They move with the seams that define their interfaces (S2 and S3 in
A1, S10 in A6). The dependency also runs the other way: `platform/pc/pic.rs`
calls `arch::timer` and `arch::time`, because masking line 0 masks the APIC
timer when that is the tick, and `pit.rs` uses `arch::timer_cal` and port
I/O. S2 (the interrupt controller) is what untangles the first.

## The lint

```bash
python tools/arch/check_leaks.py --ratchet --summary   # CI; fails on a new leak
python tools/arch/check_leaks.py -v                    # every file and line, with the rule
python tools/arch/check_leaks.py --update-baseline     # after removing leaks
```

It scans the Rust of `kernel/`, `user/` and `libs/` outside any directory
named `x86_64` and outside `platform/pc/`, and the build's own files
(`tools/`, `build_support/`, `build.rs`). Per-file counts are in
`tools/arch/leak_baseline.json` and may only go down. A line that looks like
a leak and is not one (a 4096-byte buffer on a line that mentions an offset)
ends with `// arch-ok: <why>`. The `page` rule is a heuristic: apart from
`!0xfff`, it counts a literal only on a line that names a page, an address, a
pointer or an offset, so that a driver's `1 << 12` flag or `0xfff` field mask
is not a hit.

The baseline by rule, at A0 and now:

| Rule | What it matches | A0 | A1 |
|---|---|---|---|
| `register` | An x86 register as a field (`frame.rax`, `regs.rip`, `.cr3`) | 340 | 340 |
| `crate` | The `x86_64` crate | 286 | 118 |
| `page` | A literal page size in address arithmetic (`!0xfff`; `0xfff`, `<< 12`, `4096` or `0x1000` on a line about pages or addresses) | 282 | 282 |
| `corearch` | `core::arch::x86_64`, `core::arch::asm` | 115 | 74 |
| `triple` | A target or tool name (`x86_64-unknown-none`, `qemu-system-x86_64`); not the build machine's own triple | 91 | 91 |
| `asm` | `asm!`, `global_asm!` not already counted through `core::arch` | 8 | 8 |
| | **Total** | **1122** in 364 files | **913** in 293 files |

And by where they are:

| Tree | A0 hits | A0 files | A1 hits | A1 files | Removed by |
|---|---|---|---|---|---|
| `kernel/src/tests/` | 390 | 108 of 510 | 276 | 77 | Each stage, with the code it tests |
| `kernel/src/task/` | 220 | 33 | 204 | 23 | A4 (traps, context switch, FPU), A5 (signal frames) |
| `kernel/src/process/` | 128 | 19 | 124 | 19 | A4 (the native gate), A5 (the Linux ABI) |
| The rest of `kernel/src/` | 139 | 59 | 67 | 29 | A6 (drivers, power, PAT), A3 (address space) |
| `tools/`, `build_support/` | 91 | 65 | 91 | 65 | A8 (the target table) |
| `libs/` (drivers, `lazyos-sys`) | 90 | 51 | 90 | 51 | A2 (page sizes), A6 (DMA), A8 (`lazyos-sys` raw calls) |
| `kernel/src/mem/` | 52 | 20 | 49 | 20 | A2 (addresses), A3 (address space) |
| `user/src/` | 12 | 9 | 12 | 9 | A8 (`user::entry!`) |

The lint cannot see a page size spelled another way, a `u64` that is really
a virtual address, or a struct laid out for the x86-64 Linux ABI. The `null`
backend of A9 (the neutral kernel type-checked for another target) is what
finds those.

## The test tree

Of the 108 suites under `kernel/src/tests/`, 56 have no leak in any file and
are neutral as they stand. The other 52 sort two ways. The sort below is
from each suite's own header and is provisional: a stage confirms it when it
moves the suite.

**x86-only**: they test the x86 mechanism itself, and move under
`kernel/src/tests/x86_64/` in the stage named:

| Suite | Tests | Stage |
|---|---|---|
| `arch_suite`, `gs_suite` | GDT and IST, `swapgs` | A4 |
| `string_io_suite`, `spurious_fault_suite` | The `rep insw` fixup and the classifier for page faults a hypervisor fabricates | A3, A6 |
| `percpu_suite`, `smp_suite`, `smp_ipi_suite`, `smp_entry_suite`, `smp_idle_suite`, `smp_tlb_suite`, `smp_space_suite` | Per-CPU areas, AP bring-up, IPIs, shootdown | A7 |
| `timer_suite`, `deadline_suite` (the APIC files) | PIT probe and window, APIC tick and TSC-deadline | A6 (A1 removed their lint hits; they still drive `arch::lapic` and `arch::timer`, which get their interface with the interrupt controller) |
| `task_suite/{fpu_state,avx_state}`, `signal_suite/{fpstate,xstate}` | `FXSAVE` and `XSAVE` images | A4, A5 |

**Neutral once rewritten on a seam**: they assert behaviour every backend
must have and name x86 only to set it up (a `VirtAddr`, a 4096, a saved
`rip`). The largest: `signal_suite` (72 hits), `task_suite` (41),
`dev_suite` (38), `mem_suite` (20), `linux_compat_suite` (16). `fault_suite`
(a ring-3 fault ends only its process) and `fault_resident_suite` are in
this group too. Each is rewritten in the stage that introduces the seam it
needs, and the lint's per-file count is the record of what is left.

## What A0 changed in behaviour

Nothing is meant to. Two things are not pure moves and were checked:

- The PIT code that lived in `arch/timer.rs` (the channel-0 probe, the IRQ0
  check and the channel-2 calibration window) is now `platform/pc/pit.rs`.
  The calibration starts the APIC timer's free run before it programs
  channel 2 instead of after; the gate is closed at that point either way,
  so the measured window is the same. Two new timer-suite cases
  (`timer_pit_window_times_the_tsc`, `timer_pit_window_soak`) cover the
  window, which had no test before.
- `refclock::pit_count` is `pit::count`, and `timer::probe_pit` is
  `pit::probe`.

## What A1 changed in behaviour

Nothing is meant to. Checked:

- The seams inline. The perf kernel built from the branch has no function
  from `arch::irq`, `cpu::local` or `cpu::id`, and of `arch::time` only
  `monotonic_ns`, called out of line from one site; `latency::window::open`
  disassembles to `pushfq` (the `enabled` read), `sti; nop; cli` and
  `rdtsc` in line. `irq::without` is written out (`save`, the body,
  `restore`) instead of calling the `x86_64` crate's `without_interrupts`,
  which is only `#[inline]`: a test build of the first A1 commit, which still
  called it, kept two of its instances out of line.
- Moving the window code to `latency/` put `count_tick` (the timer ISR),
  `restart` and `take_uncharged` (`schedule`) in another module from their
  callers, and LLVM stopped inlining them; they are `#[inline]` now, and
  `schedule` makes as many calls as on `main` (74 in the perf kernel).
- `irq::save` skips the `cli` when interrupts are already off, where the
  four hand-written pairs it replaced always issued it; the mask ends the
  same either way.
- `cpu::hw_random` asks `CPUID` once per boot for `RDSEED` and `RDRAND`,
  where `entropy.rs` asked three times per reseed; under a hypervisor each
  `CPUID` is an exit.
- The AHCI and NVMe drivers' bring-up clock is `time::tsc_ns`, falling back
  to `monotonic_ns`, the same arithmetic they spelled out.

## Perf baseline

The row `arch A0 ground` in [`../perf/history.md`](../perf/history.md) is the
reference the **perf** stages (A1, A3, A4, A7) compare against. It was taken
under WHPX on a fresh OS volume while other builds were running on the host,
so its interrupt and input latencies are higher than a quiet machine gives;
take a fresh row on both sides, on a quiet host, before judging a stage
against it. A0 itself was not A/B-measured against its parent: it changes
where code lives, not what runs.
