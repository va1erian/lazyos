# Portability: what is behind a seam today

**What it is.** The as-built record of uncoupling LazyOS from x86-64. The
design, the seams and the stage order are in
[`../arch-abstraction-plan.md`](../arch-abstraction-plan.md); this page says
what the tree looks like now and is updated by each stage.

**Stage reached: A0 (ground).** The x86-64 and PC code has a home and a
lint counts what is still outside it. No interface is neutral yet.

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
A1, S10 in A6).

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
ends with `// arch-ok: <why>`.

The baseline at A0, by rule:

| Rule | What it matches | Hits |
|---|---|---|
| `page` | A literal page size in address arithmetic (`0xfff`, `<< 12`, `4096` or `0x1000` on a line about pages or addresses) | 352 |
| `register` | An x86 register as a field (`frame.rax`, `regs.rip`, `.cr3`) | 340 |
| `crate` | The `x86_64` crate | 286 |
| `corearch` | `core::arch::x86_64`, `core::arch::asm` | 115 |
| `triple` | A target or tool name in the build (`x86_64-unknown-none`, `qemu-system-x86_64`) | 97 |
| `asm` | `asm!`, `global_asm!` not already counted through `core::arch` | 8 |
| | **Total, in 412 files** | **1198** |

And by where they are:

| Tree | Hits | Files | Removed by |
|---|---|---|---|
| `kernel/src/tests/` | 400 | 121 of 509 | Each stage, with the code it tests |
| `kernel/src/task/` | 220 | 33 | A4 (traps, context switch, FPU), A5 (signal frames) |
| `kernel/src/process/` | 128 | 18 | A4 (the native gate), A5 (the Linux ABI) |
| `tools/`, `build_support/` | 97 | 65 | A8 (the target table) |
| `kernel/src/mem/` | 52 | 20 | A2 (addresses), A3 (address space) |
| `libs/` (drivers, `lazyos-sys`) | about 140 | about 60 | A2 (page sizes), A6 (port I/O and DMA), A8 (`lazyos-sys` raw calls) |
| The rest of `kernel/src/` | about 150 | about 85 | A1 (interrupt mask, time, CPU features) |
| `user/src/` | 12 | 9 | A8 (`user::entry!`) |

The lint cannot see a page size spelled another way, a `u64` that is really
a virtual address, or a struct laid out for the x86-64 Linux ABI. The `null`
backend of A9 (the neutral kernel type-checked for another target) is what
finds those.

## The test tree

Of the 113 suites under `kernel/src/tests/`, 57 have no leak in any file and
are neutral as they stand. The other 56 sort two ways.

**x86-only**: they test the x86 mechanism itself, and move under
`kernel/src/tests/x86_64/` in the stage named:

| Suite | Tests | Stage |
|---|---|---|
| `arch_suite`, `gs_suite`, `string_io_suite` | GDT and IST, `swapgs`, `rep ins`/`outs` restart | A4, A6 |
| `percpu_suite`, `smp_suite`, `smp_ipi_suite`, `smp_entry_suite`, `smp_idle_suite`, `smp_tlb_suite`, `smp_space_suite` | Per-CPU areas, AP bring-up, IPIs, shootdown | A7 |
| `timer_suite`, `deadline_suite` (the APIC files) | PIT probe, APIC tick and TSC-deadline | A1 |
| `task_suite/{fpu_state,avx_state}`, `signal_suite/{fpstate,xstate}` | `FXSAVE` and `XSAVE` images | A4, A5 |
| `spurious_fault_suite`, `fault_suite`, `fault_resident_suite` | Page-fault error codes | A3 |

**Neutral once rewritten on a seam**: they assert behaviour every backend
must have and name x86 only to set it up (a `VirtAddr`, a 4096, a saved
`rip`). The largest: `signal_suite` (74 hits in 5 of 15 files), `task_suite`
(41), `dev_suite` (36), `mem_suite` (20), `linux_compat_suite` (18). Each is
rewritten in the stage that introduces the seam it needs, and the lint's
per-file count is the record of what is left.

## What A0 changed in behaviour

Nothing is meant to. Two things are not pure moves and were checked:

- The PIT code that lived in `arch/timer.rs` (the channel-0 probe, the IRQ0
  check and the channel-2 calibration window) is now `platform/pc/pit.rs`.
  The calibration starts the APIC timer's free run before it programs
  channel 2 instead of after; the gate is closed at that point either way,
  so the measured window is the same.
- `refclock::pit_count` is `pit::count`, and `timer::probe_pit` is
  `pit::probe`.

## Perf baseline

The row `arch A0 ground` in [`../perf/history.md`](../perf/history.md) is the
reference the **perf** stages (A1, A3, A4, A7) compare against. It was taken
under WHPX on a fresh OS volume while other builds were running on the host,
so its interrupt and input latencies are higher than a quiet machine gives;
take a fresh row on both sides, on a quiet host, before judging a stage
against it. A0 itself was not A/B-measured against its parent: it changes
where code lives, not what runs.
