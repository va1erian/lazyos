# LazyOS architecture abstraction plan

How the kernel, the system services and the apps stop assuming x86-64, and a
WebAssembly port that proves the result. It has two steps:

- **Step 1 (stages A0 to A9)** puts every x86-64 and PC assumption behind a
  small set of interfaces, with the x86-64 kernel behaving exactly as it does
  today after every stage.
- **Step 2 (stages WA0 to WA5)** exercises those interfaces with a second
  backend: the kernel and its native programs compiled to WebAssembly and
  running in a browser tab without an emulator.

One piece of step 2 runs early: the feasibility spike WA0a needs no kernel
change and must finish before stage A3, because the address-space and
execution seams are shaped by what it finds.

Status: step 1 is done (stages A0 to A9), and so are the spike WA0a and
the width stage WA0b. A0 moved the x86-64
code to `kernel/src/arch/x86_64/` and the PC's to `kernel/src/platform/pc/`
behind two facades and added the leak lint; A1 put the interrupt mask, the
cycle counter, CPU-local state, the hardware random source and the
interrupt windows behind neutral seams (S1 to S4, S14) with their contract
suite; A2 gave the kernel one layout, its own physical and user address
types and `phys_view` (S5); A3 made the address space an opaque handle
with one x86 page-table backend under it, and the kernel copies user memory
rather than borrowing it (S6, rule 3); A4 (#1074) put the frames the
scheduler, exception and native syscall gates save behind `TrapFrame` and
one `UserContext`, and moved the entry stubs, the context switch, the FPU
areas, the segment selectors and the thread pointer under `arch/x86_64/`
(S7); A5 split the Linux personality into neutral handlers
and an x86-64 ABI backend (`process/linux/abi/x86_64/`: the syscall
numbers, `struct stat`, `epoll_event`, the signal frame, `arch_prctl`, the
machine strings), gave program loading its `image::validate` and
`image::load` (S8, S9), and added the native calling convention per CPU to
`syscalls.abi`; A6 put the machine behind seams: the interrupt controller
(`platform::irq`, S10), port I/O and PCI configuration with ECAM beside
mechanism 1 (`platform::pio`, `platform::bus`, S11), the PAT in the x86
backend, the boot hand-off (`platform::handoff`, S12), and the two seams
the review added, the timers (`arch::timer`) and reset and power-off
(`platform::power`); A7 put the CPUs behind `arch::smp` (S13: count,
start, IPIs, stop; the x86 mechanism is the backend's `arch::mp`), moved
the per-CPU state's neutral part to `crate::percpu::Cpu`, made
`AddressSpace` opaque in fact with `flush(space, span, targets)` in the
backend, folded the Linux `syscall` gate into `arch::trap::syscall`, which
reads `clone`'s registers from the task's own frame (the per-CPU
`EntrySnapshot` is gone), and rebuilt `pagewalk` on the backend's walk; A8
gave the build one target table (`build_support/target.rs`,
`tools/lazyos_target.py`, `LAZYOS_ARCH`, refused for a CPU without a
kernel backend), `lazyos-sys` its `raw/x86_64.rs`, every program
`user::entry!`, packages an `[app] arch` that `pkgd` checks, the
third-party recipes a portable mode, `run_demo.py` and the launcher the
switch, and moved the native signal frame into `process/native/abi/x86_64/`
with `UserContext`'s fields private to `arch` (the ABI backends use
`UserRegisters`); A9 added the `null` backend (`arch/null/`,
`platform/null/`), which every target but x86-64 builds, checked the
neutral kernel with it for `aarch64-unknown-none` and
`wasm32-unknown-unknown` in CI (`tools/arch/check_targets.py`), moved what
that check found behind seams, and took the leak lint to zero (no
baseline: any leak fails). The as-built notes, the lint's history and the sort of the test
suites are in [`architecture/portability.md`](architecture/portability.md). WA0a's
prototype is `tools/wasm/spike/`, its results are in section 5.6, and they
settled two of the three decisions of section 5.3; WA0b measured the third
and chose a 32-bit kernel (5.3, item 2), and the copy seams now take a
`UserAddr`. WA1 is done in two halves. WA1a fixed the 28 width bugs
with checked conversions, type-checked the suite on every target with its
trusted-pointer cases counted, added the capabilities
`mem::ALIASED_MAPPINGS` and `exec::HOST_THREADS`, and made `Headers`
opaque. WA1b added the WebAssembly backend (`arch/wasm/`,
`platform/web/`) and runs the suite on it in Node (`python
tools/wasm/run.py`, CI `wasm.yml`): 700 cases pass and 1133 are skipped
by name with a reason, most for WA2's Workers, programs and ABI backends
or for kernel buffers still handed in through the trusted-pointer mode
(the portability page, "What WA1a changed" and "What WA1b changed").
WA2 is under way: WA2a runs each task on a Worker of its own, one at a
time (the CPU is a baton the scheduler hands over, so `HOST_THREADS` is
false; section 5.2 notes it), which lets 71 of the 75 cases that switched
tasks pass (773 pass with the two new switch cases, 1062 skipped), and builds every native program in
`user/` for wasm32 through the target table (`tools/wasm/programs.py`),
through `lazyos-sys`'s `raw/wasm32.rs` (its `cpu wasm32` lines in
`syscalls.abi` were frozen with the kernel's export in WA2b). WA2b boots
the services: the kernel exports the program gate (`syscall`, the
`cpu wasm32` lines frozen), loads checked wasm modules (`libs/wasmprog`)
onto memories of their own, mounts an ext2 OS volume from a memory disk,
and `init` starts `messengerd`, `accountsd`, `keyd`, `confd` and `logd`,
each announcing itself ready (`python tools/wasm/boot.py`, in
`wasm.yml`). WA2c makes a shared buffer a copy per mapper, synced with
its frames at its Worker's handoffs (decision 1 of 5.3; `logd`'s central subscription
now stands in the boot, and `judge.py` requires it), and adds the
deadline timer, a Worker of its own that takes the CPU from a program
spinning in its code; parallel Workers, once WA2d, are folded into WA4b,
which needs them for threads ("What WA2c changed").
WA3 is split: WA3a puts the compositor on a canvas in a browser (the
runner in a page, the framebuffer's damaged rows copied to the canvas
once a frame, the page's keyboard and absolute pointer through a ring
and a bell into the PC's decoders, and a headless-Chrome harness,
`python tools/wasm/browser.py` in `wasm.yml`); the login screen and a
scripted login (WA3b) need WA4's personality and follow it ("What WA3a
changed"). WA4 is split too: WA4a gives the kernel its WASI personality
(the preview 1 functions as kernel exports a WASI program's imports are
bound to, the work done by the Linux personality's handlers, preopens a
spawner names and the child opens as itself), and the boot starts its
first `std` program, the fixture `stdcheck`, as `user` with `/tmp` as its
preopen (`judge.py` requires its pass; decision 3 of 5.3, "What WA4a
changed"). WA4b is split again: WA4b1 gives a WASI program threads, its
waits parked in the kernel (the loader routes every `memory.atomic.wait`
and `notify` to kernel calls), puts a buffer copy at the end of a memory
the program grows itself and caps an app's memory at 256 MiB (the boot
runs a second fixture, `threadcheck`; "What WA4b changed"); WA4b2 ported
the gated files (a WASI program is on LazyOS for `lazyos-sys`, the apps'
kernel code under one `cfg(lazyos_os)`, what a WASI program creates is
0600 or 0700), builds every `xui-app` bin but the Terminal and `lrplay`
for the target (39 modules), and `init` starts the Calculator as `user`
in the page, where the harness clicks a sum on it in Chrome and Firefox
("What WA4b2 changed"); WA4c packs the core apps for `wasm32` (Calculator,
Docs, Paint, Picture Viewer on `lrplay`, Settings), `pkgd` installs them in
the page, and `init` launches each with its label and the preopens its
manifest's `files` rules give, through the `Launch` call the Start menu
makes ("What WA4c changed"). WA3b gives the page a desktop's session:
it boots to the login screen (`logind` graphical on `wasm32`, the greeter
and LazyShell built for WASI), the browser harness types a wrong password
and then the right one and launches each core app from LazyShell's Start
menu, clicking by the names the guest prints, in Chrome and Firefox;
`messengerctl launch-core` is deleted ("What WA3b changed"). WA5
measured the page against `/try/` (`tools/wasm/perf.py`,
[`perf/wasm-vs-try.md`](perf/wasm-vs-try.md)). The page is 10.3 MB
compressed against 105 MB. Its login screen is up 1.05 to 1.27 s after
the page opens, while `/try/`, measured on its pinned bundle with the same
harness (`tools/wasm/try_perf.py`), takes 21 to 32 s to reach its desktop
in Chrome and 34 to 42 s in Firefox. Its apps start in 0.1 to 0.4 s
against 3.7 to 26 s, and it repaints a dragged window once per move where
`/try/` repaints once per eight. With five apps open it holds 858 to
926 MiB of Chrome (1,294 to 1,331 MiB of Firefox), private resident;
`/try/` holds 2,218 to 2,232 MiB of Chrome with four, on the same figure.
In Firefox 163 `/try/`'s emulator ran out of memory while the second app
started, in 3 of 3 runs. The decision: `/try/` serves both, the native page by default and
the QEMU bundle as the full desktop (with a warning for Firefox until its
failure there is fixed), once the native page has a publish build, its
own COOP/COEP service worker and a Safari run ("What WA5 measured"). The numbers in section 2 come from a
survey of `main` at `68ad7e147`; they count files that mention a pattern, so
read them as sizes of the job, not exact lists.

The non-goals of [`platform-plan.md`](platform-plan.md) (section 8) used to
list "Portability beyond x86_64"; that line now points here.

## 1. Goals and non-goals

Goals:

- G1. One place per assumption. Code outside `kernel/src/arch/<cpu>/` and
  `kernel/src/platform/<machine>/` names no x86 register, instruction, page
  table bit, port or MSR, and a lint keeps it that way.
- G2. No cost on x86-64. The interfaces are modules chosen at compile time
  with `cfg(target_arch)`, never `dyn`. The latency report
  (`python tools/perf/run.py`) and the kernel suite gate every stage.
- G3. The same rule for programs: one target table drives the kernel, `user/`,
  `xui-app/` and the third-party builds, and a package says which architecture
  it was built for.
- G4. A second backend that boots. WebAssembly is that backend: it runs the
  kernel suite, the native services, the compositor on a canvas, and xui and
  LazyRAD apps.
- G5. Interfaces that also fit a real second CPU. WebAssembly has no page
  tables, interrupt controller or trap frames, so it cannot test those seams;
  section 6 checks each of them on paper against aarch64 and riscv64.

Non-goals:

- An aarch64 or riscv64 port. The plan makes one possible and stops there.
- Running existing x86-64 binaries on another architecture. WebKit, `rustc`,
  BusyBox and every package built today stay x86-64 only until rebuilt.
- Keeping any x86 name as an alias once its neutral replacement lands. Old
  paths are deleted in the stage that replaces them.
- Replacing the `/try/` bundle (QEMU on WebAssembly booting the x86 image) on
  day one. WA5 measures the native port against it and only then decides
  (it did: both, the native page by default; [`perf/wasm-vs-try.md`](perf/wasm-vs-try.md)).

## 2. Where x86-64 leaks today

`kernel/src/arch/` is 49 files and about 9,600 lines, a flat list of 35 x86
modules behind an `init()`. It defines no neutral interface, and the kernel
has no `cfg(target_arch)` at all. [`architecture/arch.md`](architecture/arch.md)
describes it as "x86_64 bring-up and the two ring-3 entry gates". About 166 files outside `arch/` refer
to `crate::arch::`, and about 100 non-test files use the `x86_64` crate
directly.

| Leak | Non-test files | Where it sits |
|---|---|---|
| Interrupt mask (`interrupts::disable`, `enable`, `without_interrupts`, `are_enabled`) | 45 | everywhere; the widest leak |
| TSC clock (`arch::time`, `_rdtsc`) | 39 and 16 | `task`, `block`, `perf`, `serial`, `sync`, `entropy` |
| Interrupt windows and accounting (`irq_window`, `irqoff`) | 35 and 13 | 36 `poll_point` call sites; the window drains the i8042 |
| Physical addresses and the physical map (`PhysAddr`, `phys_to_virt`) | 60 and 26 | `mem`, `block`, `fs`, `ipc`, `process` |
| Address space named by its PML4 (`Task.pml4`) | 40 (429 uses) | `task`, `mem`, `ipc`, `quota`, `block` |
| x86 page table bits (`mem/pte.rs`, `PageTableFlags`) | 13 and 11 | `mem`, `ipc/shared`, `ipc/syscalls/usermem.rs`, `process/linux/mmap*` |
| Page size as a literal (`4096`, `0x1000`) | 60 | everywhere |
| User address limits | 5 constants | defined twice (`usermem.rs`, `signal/harden.rs`) plus `uspace.rs`, `fs_base.rs` |
| x86 register names on saved frames | 32 | `task/signal`, `process/gate.rs`, `task/spawn.rs` |
| Entry stubs and switch code outside `arch/` | 8 | `process/gate.rs`, `task/{switch,fpu,segs,fs_base}.rs`, `mem/{mmio,wc}.rs` |
| Per-CPU and SMP calls | 18 and 9 | `task`, `mem/tlb.rs`, `sync/entry` |
| Port I/O | 12 | `block/ata.rs`, `block/virtio/io.rs`, `dev/{pci,ops}.rs`, `input`, `serial`, `display/bochs.rs`, `process/power*.rs` |
| Boot hand-off (`bootloader_api`) | 7 | `main.rs`, `mem/mod.rs`, `console.rs`, `gfx*`, `boot_media.rs` |
| Linux personality | 62 files, 13,600 lines | `process/linux/`: a match on x86-64 syscall numbers, `e_machine == 0x3e`, `arch_prctl`, `ld-musl-x86_64.so.1`, CPUID in `/proc/cpuinfo` |

Outside the kernel:

- `libs/lazyos-sys/src/raw.rs` issues `int 0x80` and is already gated on
  `target_arch` with an `-ENOSYS` fallback. It is the only inline assembly in
  `libs/`.
- `user/` (426 files) has no `target_arch` and no assembly outside two test
  programs. Each binary defines `_start` by hand (about 64 files), and
  `user/link.ld` fixes the load address.
- `xui-app/` (1,425 files) has no assembly and no intrinsics. It is a `std`
  program for `x86_64-unknown-linux-musl`, and 89 of its files use
  `std::thread`.
- The triples are literals: `x86_64-unknown-none` 15 times, the musl triples
  about 90 times, `qemu-system-x86_64` 37 times, across `Cargo.toml`,
  `.cargo/config.toml`, `rust-toolchain.toml`, `tools/` and the workflows.
- Third-party builds pick x86 code on purpose: OpenSSL with its assembly
  (`tools/webkit/recipes_net.py`), the JavaScriptCore JIT, simdutf's AVX paths.
- All kernel tests run in QEMU (`kernel/src/tests/`, 509 files). Nothing in
  the kernel compiles for the host, while all 78 `libs/` crates do.

Two things already point the right way. The kernel takes its hardware-free
logic from `libs/` crates (`ext2fs`, `gpt`, `membook`, `nvme`, `ahci`,
`virtio`, `acpi`) through small seams such as `BlockIo::pace`. And the SMP
work ([`smp-plan.md`](smp-plan.md)) has made the single-CPU assumptions
explicit and moved per-CPU state into one struct.

## 3. The shape of the abstraction

### 3.1 Two axes

A CPU architecture and a machine are different things. An aarch64 port
replaces the first and most of the second; a second x86 machine type would
replace only the second. Today both are mixed in `arch/` and in the drivers.

| Axis | Owns | x86-64 today |
|---|---|---|
| **CPU** (`kernel/src/arch/<cpu>/`) | interrupt mask, saved frames, context switch, FPU state, thread pointer, address space format, syscall entry, cycle counter, CPU start and IPIs | GDT, IDT, MSRs, `swapgs`, XSAVE, 4-level tables, `int 0x80`, `syscall`, TSC, INIT/SIPI |
| **Machine** (`kernel/src/platform/<machine>/`) | boot hand-off, interrupt controller, timers, wall clock, console, firmware tables, bus configuration access, power | `bootloader_api`, PIC and I/O APIC, PIT, HPET, CMOS, COM1, ACPI, PCI ports 0xCF8/0xCFC, i8042 |

The local APIC is the awkward case: it is the machine's interrupt controller
and also how x86 sends IPIs and takes timer interrupts. It stays under
`arch/x86_64/` and implements the machine's controller interface.

One leak crosses the axes and is fixed first: `irq_window::poll_point` drains
the i8042 FIFO. The window becomes neutral code that calls
`platform::window_poll()`, and the PC supplies the i8042 drain.

### 3.2 The seams

`kernel/src/arch/mod.rs` becomes a facade: it selects one backend by
`cfg(target_arch)` and re-exports the items below. A backend that lacks an
item fails to compile, which is the contract check. Everything is a free
function or a concrete type, so calls inline as they do now.

| Seam | Interface (sketch) | Replaces |
|---|---|---|
| S1 Interrupt mask | `irq::disable() -> Saved`, `irq::restore(Saved)`, `irq::without(f)`, `irq::enabled()`, `irq::wait()` | the `x86_64::instructions::interrupts` calls, `hlt` |
| S2 Time | `time::cycles()`, `time::cycles_to_ns()`, `time::monotonic_ns()`, `platform::wall_clock()` | `_rdtsc`, `arch::time`, `arch::rtc` |
| S3 CPU-local | `cpu::id()`, `cpu::local() -> &Cpu` with neutral fields; backend state in `Cpu::arch` | `%gs` access, `percpu::OFF_*` |
| S4 Windows | `window::poll_point()` and `irqoff` move to neutral `kernel/src/latency/`, built on S1, S2 and `platform::window_poll()` | `arch::irq_window`, `arch::irqoff` |
| S5 Addresses and layout | `PhysAddr`, `UserAddr` newtypes; `layout::{PAGE_SIZE, USER_TOP, SHARED_WINDOW, KERNEL_BASE}`; `mem::phys_view(addr, len)` | the `x86_64` address types, literal `4096`, the five user-limit constants, `phys_to_virt` |
| S6 Address space | `AddressSpace` (opaque, `Copy`, with a generation); `Prot { read, write, exec, user }`; `Kind { Anon, Cow, Shared, Mmio, Dma }`; `Fault { addr, write, exec, user, present }`; `map`, `unmap`, `protect`, `query`, `for_each_leaf`, `copy_in`, `copy_out`, `activate`, `flush`, `new`, `destroy` | `Task.pml4`, `mem/pte.rs` bits, `PageTableFlags`, `Cr3`, `tlb::flush`, `PageFaultErrorCode`, `arch/pagewalk.rs`, the second walker in `usermem.rs` |
| S7 Traps and execution | `TrapFrame` with `pc`, `sp`, `syscall_nr`, `arg(n)`, `set_ret`, `set_pc`, `set_sp`; `exec::{new_context, switch, enter_user}`; `FpState`; `tls::{get, set}` | register field names, `task/{switch,fpu,segs,fs_base}.rs`, `process/gate.rs`, `arch/linux.rs` |
| S8 User ABI | per `(personality, cpu)` modules: syscall numbering, argument order, struct layouts, signal frame, `e_machine`, interpreter name, `uname`, cpuinfo, auxv | the literals in `process/linux/`, `task/signal/frames.rs`, `process/elfhdr.rs` |
| S9 Program image | `image::validate(bytes)`, `image::load(aspace, bytes) -> Entry` | the ELF loader used directly by spawn |
| S10 Interrupt controller | `platform::irq::{mask, unmask, eoi, route, msi_message}`; lines are neutral numbers | `arch::irqchip`, `ioapic`, `pic`, `dev/msi_hw.rs` |
| S11 Device access | `platform::bus::{cfg_read, cfg_write}`; port I/O as an optional capability `platform::pio`; `mem::map_device(phys, len, caching)` | `arch::io` in drivers, mechanism 1 in `dev/pci.rs`, PAT code in `mem/wc.rs` |
| S12 Boot hand-off | `Handoff { memory, framebuffer, firmware, cmdline, boot_volume }`, built by the machine's adapter | `bootloader_api::BootInfo` in 7 files |
| S13 CPUs | `smp::{count, start(cpu), ipi(cpu, kind)}`; shootdown policy (which CPUs may hold a space) stays in `mem/tlb.rs`, which hands that target set to the backend's `flush` | `arch/smp/*` called from `mem` and `task` |
| S14 Features and entropy | `cpu::features()`, `cpu::hw_random()` | CPUID and RDRAND outside `arch/` |

Three rules hold for all of them:

1. **A seam describes what the kernel needs, not what x86 has.** `Kind::Cow`
   is a request; the x86 backend packs it into a software bit of the entry and
   another backend may keep a side table.
2. **Capabilities are explicit where a backend cannot comply.** Port I/O, MSI,
   aliased mappings and asynchronous preemption are `const` capabilities the
   neutral code tests. The device syscall's PIO op returns `-ENOSYS` on a
   machine without ports instead of failing to build.
3. **Validation stays neutral, and user memory is copied, not borrowed.**
   `user_ptr.rs` and `usermem.rs` keep the policy (range, presence, user,
   writable, materialise) and call `query`; the bytes then move with
   `copy_in` and `copy_out`. Security review can read one validator for every
   architecture. The functions that hand out a slice of user memory
   (`try_bytes`, `try_bytes_mut`, `try_resident_bytes`, the legacy `bytes`)
   are deleted in A3 and their callers copy instead: a borrowed view cannot
   exist on a backend where the program's memory is not the kernel's, and on
   x86 it is a reference into memory another thread of the task can change.
   A caller on a measured hot path gets `with_user_bytes(addr, len, f)`, which
   the x86 backend runs on the mapped pages and another backend runs on a
   bounce buffer.
4. **A frame is kernel-owned memory, wherever it lives.** `PhysAddr` names a
   frame from the kernel's allocator and `phys_view` returns its bytes. On x86
   that is the physical map. On a backend without one, frames are pages of the
   kernel's own memory, so the block cache, the page cache and IPC buffers
   keep working unchanged; what does not exist there is a frame that is also a
   user page, which is the aliasing capability of rule 2.

### 3.3 The lint

`tools/arch/check_leaks.py --ratchet`, modelled on
`tools/sync/check_locks.py`, counts per file, outside `arch/<cpu>/` and
`platform/<machine>/`: uses of the `x86_64` crate, `core::arch::x86_64`,
`asm!` and `global_asm!`, x86 register field names, backend module paths
(`crate::arch::x86_64::`), literal page sizes in address arithmetic, and
x86-64 triples in `tools/` and `build_support/`. Its `facade` rule (added
by the review of A0 to A5) also counts neutral kernel code that reaches a
backend module through the facade's re-export (`crate::arch::lapic`), and
its `usercopy` rule keeps the raw user-memory accessors of S6 to
`user_ptr`. A personality's ABI backend (`process/<p>/abi/<cpu>/`) may
name the CPU's ABI but no instruction and no backend module. A0 recorded the baseline;
each stage lowered it; A9 set it to zero and deleted the baseline file, so
any leak fails. It is on the "before you push" list in `AGENTS.md`.

The lint covers `kernel/src/tests/` too (509 files, more than half the
kernel's lines), with one exemption: `kernel/src/tests/x86_64/`. A0 sorts
every suite into neutral or x86-only, and each stage moves the tests of the
code it touches: a test that asserts a neutral behaviour is rewritten on the
seam, and a test of the x86 mechanism itself (a GDT selector, an XSAVE
layout, a PTE bit) moves under `tests/x86_64/`. The stage sizes below count
non-test files; expect about as many test files again.

## 4. Step 1: the abstraction layer

Every stage keeps these gates: `cargo build`; the kernel suite
(`python tools/test/run.py --accel none`) in full; a desktop boot with pixels
read; and, for stages marked **perf**, `python tools/perf/run.py --label <stage>`
on fresh OS volumes on both sides with no regression beyond run-to-run noise.
Each stage is reviewed at `/code-review high` as kernel work.

Each new seam ships with a contract suite in `kernel/src/tests/arch_contract/`
that every backend must pass: correctness cases, and a soak (for S6, millions
of map, protect, query and unmap operations with the frame count checked at
the end; for S1, nested save and restore from interrupt and task context; for
S7, frame accessors round-tripped through a real syscall and signal).

| Stage | What moves | Size and risk |
|---|---|---|
| **A0** Ground | Move `arch/*` to `arch/x86_64/` behind a re-exporting facade, and the PC parts (`pic`, `rtc`, `refclock`, `acpi_tables`, `raw_serial`, the PIT half of `timer`) to `platform/pc/`. Add the lint and its baseline. Record a perf baseline. Rewrite `arch.md` around the facade and add `docs/architecture/portability.md` for the as-built notes. | Pure moves. Low. |
| **A1** Thin, wide seams | S1, S2, S3, S14, and S4 with the i8042 hook. About 100 files, mechanical. Check the disassembly of `irq::without` and `time::cycles` still inlines to `cli`/`sti` and `rdtsc`. | Low per file, wide. **perf** |
| **A2** Addresses and layout | S5: the newtypes, one `layout` module, `PAGE_SIZE` everywhere, the duplicated limits deleted. `phys_to_virt` becomes `phys_view` with a length, so a backend without a physical map can refuse. | Medium, about 120 files. |
| **A3** Address space | S6. `Task.pml4: u64` becomes `Task.aspace: AddressSpace`. The two page table paths (the `x86_64` crate's `Mapper` in `mem/mod.rs` and the raw walkers over `mem/pte.rs`) become one x86 backend. COW, reclaim, file maps and teardown are rewritten on `for_each_leaf`. | The riskiest stage. Split per caller (teardown, COW, fault, mmap, shared buffers, user pointer validation), each with its soak. **perf** |
| **A4** Traps and execution | S7. The stubs in `process/gate.rs` and `task/switch.rs`, and `task/{fpu,segs,fs_base}.rs`, move under `arch/x86_64/`. Dispatch reads `frame.arg(n)`. The three register structs (`Regs`, `UserContext`, `UserRegs`) collapse into one `TrapFrame` and one `UserContext`. | High: the entry stub contract in `architecture/tasks.md`. **perf** |
| **A5** User ABI | S8 and S9. `process/linux/` splits into neutral handlers and `abi/x86_64.rs` (number table, struct layouts, `arch_prctl`, auxv, interpreter). Signal frames move to `abi/`. The native table in `libs/lazyos-sys/abi/syscalls.abi` is already neutral; its calling convention gets a per-CPU section. | Medium. The ABI bench is the gate. |
| **A6** Machine | S10, S11, S12. Drivers in the kernel take a `platform::pio` handle or do not build for a machine without one. PCI configuration goes through `platform::bus`, with ECAM added beside mechanism 1 as the second implementation that keeps the interface honest on real hardware. `Handoff` replaces `BootInfo`. Two seams the review of A0 to A5 found missing: the deadline and tick timers (`arch::timer`, `event_timer`, `tick_timer`, which `task/*` calls today) get a neutral timer interface, and reset and power-off get `platform::power` (`process/power.rs`'s triple fault, the port I/O of `power*.rs`). The i8042 probe in `arch::x86_64::init` moves to `platform::init`. | Medium. A boot on real hardware as well as QEMU. |
| **A7** CPUs | S13. `mem/tlb.rs`, `sync/entry*` and `task/{idle,kick}.rs` call `smp::ipi` and `cpu::local()`. From the review: `AddressSpace` becomes opaque in fact (its encoding moves into the backend, backend calls take the handle, `root()` leaves the neutral API, and `flush(space, range, targets)` is the backend call); the per-CPU state types leave `arch/x86_64/percpu/state.rs` for a neutral home; `arch::linux` folds into a gate-neutral `arch::trap::syscall` that reads `clone`'s context from the task's own frame, which drops the per-CPU `EntrySnapshot` from the facade; `arch/x86_64/pagewalk.rs` is rebuilt on the backend's `aspace` walk. | Medium; follows the SMP plan's own gates (`-smp 2/4`, chaos sweep). **perf** |
| **A8** Programs and build | One target table (`build_support/target.rs`, mirrored for Python in `tools/lazyos_target.py`) holding the kernel triple, the user triples, the QEMU binary and the C toolchain flags; `LAZYOS_ARCH` selects a row (default `x86_64`). `lazyos-sys` gets `raw/<cpu>.rs`. A `user::entry!` macro replaces the hand-written `_start` of each binary (about 64 files). Package manifests gain `arch`, and `pkgd` refuses a mismatch. Third-party recipes take a "portable" mode (OpenSSL `no-asm`, JavaScriptCore C loop, simdutf fallback). The GUI launcher and `run_demo.py` gain the switch. From the review: the native signal frame's register dump (`build_native_frame`, `parse_native_frame`) moves into a per-CPU backend of the native ABI, and `UserContext`'s fields become private to `arch` and the ABI backends. | Wide, shallow. |
| **A9** Proof | A `null` backend whose functions are `unimplemented!()`, checked in CI with `cargo check -p kernel` for `aarch64-unknown-none` and `wasm32-unknown-unknown`. It proves the neutral kernel type-checks with no x86 item in scope. Lint baseline reaches zero. | Small, but it finds what the lint cannot see. |

Order matters in three places. A1 goes first because it is mechanical and
removes the noise from every later diff. The spike WA0a (section 5.3)
finishes before A3 starts, so the address-space and execution seams are built
once. A3 goes before A4 because the trap code needs `AddressSpace` and
`Fault`. A5 to A8 are independent of each other
once A4 is in and can run in parallel sessions on disjoint files.

## 5. Step 2: WebAssembly as the second backend

### 5.1 Why this target

It is the cheapest second backend to test (a browser and Node, no second
emulator or hardware), and LazyOS already ships in a browser: `/try/` boots
the x86 image under QEMU compiled to WebAssembly, in a bundle of about
100 MiB. A native port should be smaller and faster, since it drops the
translator and the emulated machine; WA5 measures by how much. It is also the hardest possible exercise for
the seams, because WebAssembly has none of the things the kernel takes for
granted:

| The kernel assumes | WebAssembly gives |
|---|---|
| An MMU: page tables, protection, faults, demand paging | One flat linear memory per instance, grow-only, no protection, no faults |
| Several mappings of one frame (shared buffers, COW, file maps) | No aliasing: a byte lives in exactly one memory at one address |
| Interrupts and a mask | No asynchronous entry at all |
| Saved registers, stack switching, preemption | No access to the stack or program counter; a running thread cannot be stopped, only terminated |
| Privilege rings and a trap instruction | Imports: a module can call only the functions it was given |
| Loading machine code at run time | New code only as a whole new module, compiled by the host |

### 5.2 Execution model

The model, as the WA0a spike confirmed it (section 5.6):

- **One Worker per task.** Each Worker holds two instances: the **kernel
  module**, instantiated on the one shared kernel memory with its own stack,
  and the **program module** on its own private memory. That private memory is
  the task's address space, so `AddressSpace` is a handle to a memory object.
- **A syscall is an import call.** The program imports `lazyos.syscall` and
  the kernel instance exports it, so the call goes straight from WebAssembly
  to WebAssembly with no JavaScript between. The kernel code runs on the
  caller's thread, as it does on x86. The task's identity is a global of its
  kernel instance, which the program cannot reach: the kernel-stamped identity
  rule holds without a privilege ring.
- **A Worker is a CPU.** Nothing can interrupt a Worker, so `irq::disable`
  is a no-op and the per-CPU half of "interrupts off means nobody else is
  here" holds by construction. Exclusion between Workers is the SMP kernel's
  own locking, whatever it is at the time: the entry lock of S8.3 today ("at
  most one CPU executes kernel code"), finer locks where S8.4 and later remove
  it. Locking that is correct for N real CPUs is correct for N Workers, so the
  port adds no concurrency rule of its own. Two consequences: this backend
  always builds the SMP kernel (`LAZYOS_SMP=1` is not optional for it, since
  the single-CPU build compiles the entry lock out), and blocking is "release
  what the SMP kernel releases, then sleep in `memory.atomic.wait` on the
  kernel memory".
- **No context switch.** `exec::switch` does not exist on this backend; the
  capability `exec::HOST_THREADS` tells the scheduler that each task has its
  own thread, and the run queue reduces to accounting and wakeups. This seam
  exists only for WebAssembly, and section 6 says so.
- **As built in WA2a: one Worker at a time.** Each task has its Worker,
  but they do not run in parallel yet: the backend is one CPU, the
  scheduler picks a frame, and `exec::switch` wakes the Worker parked at
  it and parks the caller (`arch/wasm/threads.rs`). That keeps the
  single-CPU kernel's rules unchanged and `HOST_THREADS` false; the model
  above (a Worker per CPU under the SMP kernel, the host scheduling the
  tasks) replaces it once programs run.
- **Interrupts are doorbells.** One kernel Worker with no program sleeps on a
  doorbell word with the next timer deadline as its timeout. The page's main
  thread writes input events to a shared ring and notifies it; that Worker
  enters the kernel like any other CPU and runs the handler. Nothing polls.
  `poll_point` is a no-op, and `IRQOFF:MAX` reports the longest stretch a
  Worker kept the others out of the kernel.
- **Killing a task never interrupts kernel code.** Terminating a Worker that
  is inside a syscall would leave kernel locks held for ever. Each task has a
  state word in kernel memory, and every transition is a compare-and-swap, so
  a kill that races a syscall entry or return is decided by whichever lands
  first. Entry moves `user` to `kernel` and return moves it back. A kill moves
  `user` to `killed`, reaps the task from the killer's thread, and only then
  asks the page to terminate the Worker; a later syscall entry finds `killed`
  and parks at the gate. A kill that finds `kernel` moves it to `dying` and
  wakes the task if it is blocked; the task sees `dying` when its syscall
  returns, reaps itself and leaves. The spike runs all four cases (5.6).
- **The kernel touches a task's memory only on that task's own threads.** The
  copy helper in a Worker is bound to the kernel memory and that Worker's
  program memory, so a syscall copies its own arguments and results and
  nothing else. Data for another task goes through a kernel buffer and is
  copied out by the receiver in its own syscall, which is how Messenger
  already delivers. The x86 paths that walk a foreign task's table
  (`ipc/syscalls/usermem.rs`) need this rework before WA2.
- **Every user range is checked before it is copied.** A copy that ran off
  the end of a program's memory would trap inside the kernel with its locks
  held, which is a kernel panic here, not an `-EFAULT`. The neutral validator
  of section 3.2 (rule 3) is therefore not optional on this backend.
- **User memory access goes through the seam.** The kernel cannot address a
  program's memory with a pointer. `user_ptr` and `usermem` call
  `AddressSpace::copy_in` and `copy_out`, which the backend implements with a
  small helper module that imports both memories and copies between them (the
  multi-memory feature; Rust does not emit it, so the helper is hand-written
  WebAssembly), or with a JavaScript copy on an engine without multi-memory. On x86 the same calls are the
  existing walk and `memcpy` (rule 3 of section 3.2).
- **The machine is the page.** `platform/web/`: console to the developer
  console and an on-page log, the framebuffer as a shared pixel buffer the
  main thread blits to a canvas at the display's refresh rate, input from DOM
  events, the block device as an in-memory image (later the browser's private
  file system), the clock from the page, entropy from the browser's generator.
  `devd` sees an empty bus; no hardware driver is built.

### 5.3 Decisions

Three choices decide the rest and could not be settled by reading, so stage
WA0 is a feasibility spike. **WA0a**, a standalone prototype outside the
kernel, is done and settled the first and third; it gated A3. **WA0b**,
done, measured the neutral kernel of A9 and settled the second.

1. **Shared buffers: decided, per-task memories with copies, under a
   ceiling.** Messenger `Buffer` fields, surfaces and event rings are one
   frame mapped into two address spaces, which WebAssembly cannot do. The
   options were:
   (a) per-task memories, and a shared object becomes a private copy in each
   mapper with explicit transfer at the existing sync points (`present`, ring
   doorbells);
   (b) the kernel and the trusted native services share one memory and only
   apps are isolated;
   (c) one memory for everything, with isolation left to the browser.
   The spike measured (a): copying a whole 1920x1080 surface across the
   memory boundary takes about 0.3 ms and a 2560x1440 one 0.8 to 1.5 ms; a
   400x300 damage rectangle takes about 0.01 ms. Cost does not rule (a) out.
   What the spike found instead is a count limit: Chromium refuses a new
   WebAssembly memory after about 124 in one page, whatever their size and
   whether shared or not. Threads do not count against it (400 Workers
   started without trouble), so the ceiling is on processes: about 120.
   A desktop with twelve apps open runs 40 processes (5.6), so the ceiling
   leaves room. The decision is (a), with `task_max` for processes capped
   near 100 on this backend, and (b) held in reserve: moving the trusted
   services into the kernel's memory removes one memory each. Option (c) stays ruled out. The capability
   `mem::ALIASED_MAPPINGS` is the seam the rest of the kernel sees. One
   consequence is not yet designed: a ring that both sides poll without a
   syscall cannot exist under (a), so event rings become syscall-driven on
   this backend (open question 2).
2. **Pointer width: decided, a 32-bit kernel (`wasm32`).** The kernel is
   64-bit in habit: `u64` addresses in structs and syscall arguments,
   `as usize` on file offsets. The 32-bit target is supported by every
   browser; 64-bit memories shipped in Chrome 133 and Firefox 134, were
   still missing from Safari in the sources found, and are slower by design
   according to the SpiderMonkey team. The spike adds one fact: Chromium
   allows only 61 64-bit memories in a page, half the 32-bit count, so
   programs stay 32-bit. WA0b measured the kernel at the A9 tip
   ([`architecture/portability.md`](architecture/portability.md), "What WA0b
   decided"):
   - **The compiler finds nothing about width.** `cargo check -p kernel`
     passes for `wasm32-unknown-unknown`, `aarch64-unknown-none` and
     `wasm64-unknown-unknown` alike. With the suite (`LAZYOS_TESTS=1`) each
     has the same 227 errors, every one a name the null backend lacks
     (220 unresolved names, 4 missing methods, 3 missing paths, all but one
     in `kernel/src/tests/`).
   - **The silent part is bounded.** Clippy's `cast_possible_truncation`
     finds 323 casts of a 64-bit integer to `usize` in the neutral kernel
     (and 50 in the libraries it links). About 200 are constants
     (`PAGE_SIZE as usize`), descriptors, process ids and slots, harmless;
     many of the rest are bounded by a check just before the cast. A sample
     read by hand found 28 real 32-bit bugs in 16 files, none a
     memory-safety bug; the buckets that hold them have about 100 casts,
     which bounds what a full reading could add: a file offset or a file-size
     difference cast before it is bounded (a file past 4 GiB would read or
     write the wrong length, or mirror a write at the wrong offset), and a
     caller's length or buffer capacity cast before a `min` or a compare (a
     length of 4 GiB plus `n` would count as `n`). They are WA1's work,
     listed in the portability page.

   So the kernel is 32-bit, as the programs are: one memory type for the
   whole page, Safari included, and the faster engine path. The 64-bit
   memory kernel stays the fallback at the cost of Safari, and nothing the
   measurement found needs it. The rule stands: a 32-bit kernel is work no
   real 64-bit port needs, so it enters the neutral code only as honest
   `usize` handling, checked conversions (`usize::try_from`, saturating where
   a `min` follows) that are free on x86-64, never as a narrower type for a
   file offset or a size. `UserAddr`, `PhysAddr` and file offsets
   stay `u64` in the neutral kernel; turning a user address into a
   32-bit offset into a program's memory is the backend's job, at the copy
   seams that now take a `UserAddr`.
3. **The `std` target for apps: decided, a WASI personality.** xui apps use
   `std` on musl through the Linux personality, and musl has no WebAssembly
   port upstream. A third personality beside NATIVE and LINUX implements the
   WASI preview 1 imports and its thread spawn, so apps build for
   `wasm32-wasip1-threads` (tier 2 with `std`). Its handlers reuse the neutral
   halves that A5 splits out of `process/linux/`. The spike ran
   `cargo check --workspace` on `xui-app` for that target, unchanged: 44 of
   45 packages type-check. What fails:
   - **Mail** (`xui-mail`): `tokio` with its network features, `socket2`,
     `rustls-native-certs`, and the C build of `libsqlite3-sys`. Out for WA4.
   - **Terminal** (`xui-term`): 22 errors, all in the pty and job code
     (`from_raw_fd`, `pre_exec`, `arg0`). It needs fork and a pty; out.
   - **The three webd demo programs**: out with webd.

   Type-checking is not working. 26 files gate their LazyOS code on `unix` or
   `target_os = "linux"` (mainly `xui-app/src/backend.rs`,
   `src/platform/system.rs` and `src/platform/notify.rs`), so on this target
   they compiled their fallback, not the code that talks to the compositor
   and Messenger. Porting those files is the real work of WA4: the wait and
   wake path (`epoll`, `eventfd`) moves to the native wait-set syscalls,
   which a WASI program can import beside the WASI functions and which both
   architectures then share, and the `mmap` of surfaces becomes the present
   call of decision 1.

   **WA4a settled what the decision left open** (each choice with its
   reason; "What WA4a changed" in the portability page has the rest):
   - **Preview 1, not the component model.** Rust's tier-2 `std` target
     with threads is `wasm32-wasip1-threads`, browsers run core modules
     only, and preview 2's resources would need a component runtime in the
     page. The table is `libs/wasiabi` (every import with its exact type,
     WASI's errnos, the byte layouts), held to the `wasi` crate by host
     tests.
   - **One kernel export per import, the same gate.** The host binds
     `wasi_snapshot_preview1.<name>` to the kernel's `wasi_<name>` export
     (true type, so a JS wrapper adds nothing but the CPU wait), which
     packs the parameters into the six words of a syscall frame and enters
     the gate `lazyos.syscall` uses: one entry, restart and return path,
     one stack reserve, one set of interrupt rules.
   - **No third personality number.** On wasm32 the `spawnv` personality
     `LINUX` is the `std` personality, so it is WASI: every spawn path a
     session uses (init's rows, `spawnv` with a stamped credential) starts
     WASI programs unchanged. The module's contract must match: a native
     spawn refuses a WASI module and the reverse (`wasmprog::Kind`, kept
     with the space; the WASI gate refuses a task whose module is not
     WASI).
   - **Messenger through the native gate.** A WASI program may import
     `lazyos.syscall` beside the WASI functions, as a Linux task on the PC
     makes native calls: Messenger, wait sets and the present call reach
     `std` programs through `lazyos-sys` unchanged, with no second
     protocol. MIDL is untouched.
   - **Preopens: none by default, named by the spawner, opened by the
     child.** A WASI program reaches files through directory descriptors;
     the kernel stamps none on its own (no root, no home). `spawnv` takes
     a block of absolute paths in normal form (at most 8, 1 KiB), and the
     child opens each at its first WASI call as itself, with its stamped
     credential and label, so a preopen grants nothing its identity does
     not hold; the identity stays the boundary, as for every program (a
     WASI program that imports `lazyos.syscall` can name paths through
     native calls). Inside WASI a path is relative to a directory
     descriptor and never climbs out of it (`..` past it, or an absolute
     path, is `NOTCAPABLE`; lexical folding is the real answer, the VFS
     has no symbolic links). For packages (WA4c) `pkgd` and the launcher
     derive the list from the manifest's `files` rules, `$HOME` expanded.
   - **Threads: a wait the kernel sees, not parallel Workers (WA4b1).** A
     thread (`wasi.thread-spawn`) is a task of the program's process (the
     same space, descriptors and directory, as a `clone` thread) whose
     Worker instantiates the program's module on the program's shared
     memory and calls `wasi_thread_start`. WASI's blocking (`Mutex`,
     `Condvar`, `join`, the allocator's lock) is `memory.atomic.wait` in
     the program's own code, which would hold the one CPU baton of 5.2
     until the deadline timer takes it, and forever if the program holds
     buffer copies. So the loader rewrites every `memory.atomic.wait32`,
     `wait64` and `notify` into its offset and a call of one of three
     helpers it appends, which calls the kernel (`lazyos.atomic_*`, parked on the Linux futex queue keyed
     by the space and address; the compare and the park are one step, the
     mask closed and one CPU in the kernel). Measured on the prebuilt
     `std` and wasi-libc: `threadcheck` has 69 wait and notify sites,
     `stdcheck` 19; routing them makes each module about
     7 % smaller (the inline sequences become calls) and takes about
     1 ms. Parallel Workers (WA2d) were not chosen: the kernel's one CPU
     (`HOME`, the mask, the gate's turn words, `IN_GATE`) and the copy
     sync at handoffs all assume one Worker runs at a time; changing that
     is SMP for the wasm kernel, a stage of its own, and buys threads
     nothing a page needs yet. What it leaves: threads of one program
     never run at once, and a program holding copies (every app, its
     surfaces) is never taken by the timer, so one compute-bound thread
     holds the CPU until its next call (portability.md, "What WA4b
     changed", Left).
   - **Buffer copies in a self-grown memory (WA4b1).** wasi-libc's
     `malloc` grows the memory itself (`memory.grow`), so a WASI program
     never has the unused tail a native one's `sbrk` leaves for the
     kernel's copies (WA2c). For a WASI program the kernel places a copy
     by growing the shared memory at its end (one host `memory.grow`,
     atomic against the program's own on any thread, so the range is no
     one else's), charged first, the rest of the last 64 KiB page kept as
     a spare for the next copy; its `sbrk` is refused, so no break moves
     over the libc's bytes. An app's memory is capped at 256 MiB
     (`limits::WASI_MEMORY_MAX`) whatever the module declares: a shared
     memory reserves its whole maximum when it is made, and wasm-ld
     declares 1 GiB.

WA0b exited with the 32-bit and 64-bit error counts of the neutral kernel
recorded (item 2) and the pointer width chosen.

### 5.4 What does not carry over

| Feature | On WebAssembly |
|---|---|
| `fork` and copy-on-write | Not available. `spawn` only. BusyBox, `dash` and anything that forks are out. |
| File-backed and shared `mmap` | Private maps become read-into-memory; shared file maps are refused. |
| `mprotect`, guard pages | Refused or ignored; the host traps a stack overflow instead. |
| Signals | Delivered at syscall boundaries only. `SIGKILL` terminates the Worker when the task is in user code (5.2). A task that spins without a syscall can only be killed. |
| Preemption and priorities | The host schedules threads; LazyOS classes become advisory. |
| The Linux personality | Not built. Every existing musl binary needs a rebuild for the WASI personality. |
| WebKit, LazyWeb+, `rustc`, the JavaScriptCore JIT | Out of scope. The page is already inside a browser. |
| Hardware drivers, USB, sound, Wi-Fi, real networking | Out of scope for this plan; a network bridge over WebSocket is a later, separate plan. |
| SMP tuning, perf harness numbers | Not comparable; WA5 defines its own measures. |

### 5.5 Stages

| Stage | Result | Gate |
|---|---|---|
| **WA0a** Spike, before A3 | **Done.** The prototype (`tools/wasm/spike/`), the shared-buffer decision and the app target decision of 5.3. | Section 5.6. |
| **WA0b** Width, after A9 | **Done.** A 32-bit kernel (5.3, item 2): no width error from the compiler on any target, 323 casts of a 64-bit integer to `usize`; a hand-read sample found 28 real bugs (at most about 100), listed for WA1. The copy seams (`arch::aspace::{load_user, store_user, copy_user_in, copy_user_out, borrow_user, borrow_user_mut}`) take a `UserAddr`; the seams left on a bare `u64`, and why, are in the portability page. x86-64 code unchanged. `check_targets.py --casts` reports the cast count. | The WA0b exit line in 5.3. |
| **WA1** Kernel in Node | **Done.** WA1a: the width fixes (323 casts to 294), the suite on every target, the two capabilities, `Headers` opaque. WA1b: `arch/wasm/` and `platform/web/` (one linear memory, the kernel half a fixed view of it, user spaces as software tables reached through the copy seams; 5.2's per-program memories wait for WA2), the suite in Node Workers with the trusted-pointer mode off: 700 pass, 0 fail, 1133 skipped by name with a reason (543 trusted pointers, 359 fork, 75 task switches, 65 Linux ABI, 60 programs, 31 hardware, disk and accounting); `HOST_THREADS` is true but one Worker runs everything, so a switch to another task panics (WA2); contract cases for both capabilities; the S6 soak at four million operations (forty with `--soak`); `LAZYOS_ARCH=wasm32` refused with where its suite runs. x86-64 code identical. | `python tools/wasm/run.py`: the neutral suite and the contract suites pass, same `TEST:` protocol. A new CI workflow (`wasm.yml`). |
| **WA2** Native userspace | `user/` builds for the target through the A8 table. `init`, `messengerd`, `logd`, `confd`, `keyd`, `accounts` and the ext2 OS volume on a memory disk. **WA2a done:** a Worker per task, one running at a time (`HOST_THREADS` false; 5.2's note), 71 of the 75 task-switch cases pass, plus two new switch cases (773 pass, 0 fail, 1062 skipped; four re-listed as `spin`, `device` and `timer`); every program in `user/` builds for wasm32 (`tools/wasm/programs.py`, in `wasm.yml`), the gate in `raw/wasm32.rs` (its `cpu wasm32` lines frozen in WA2b, with the kernel's export). x86-64 code identical. **WA2b done:** the kernel's `syscall` export and program Workers (the `cpu wasm32` lines frozen), per-program memories through the host, the module loader (`libs/wasmprog`), the memory disk, a kernel stack guard, the boot harness (`tools/wasm/boot.py`: the five services ready, judged by `judge.py`); the suite at 786 pass, 0 fail, 1062 skipped. x86-64 code identical. **WA2c done:** shared buffers as a copy per mapper, synced at their Worker's handoffs (5.3, decision 1; the boot's `LOGD:CENTRAL:READY` required by `judge.py`), and the deadline timer: a Worker of its own takes the CPU from a program in its code at the tick (not from one holding buffer copies, for which it waits on the bell), the host letting a program into the kernel only once it holds the CPU; the suite at 800 pass, 0 fail, 1062 skipped (fourteen new cases: two mappers, churns, a soak, a parked call's kernel write, refused creates, a write before exit, copies or frames, a self-grown program, and the call cost of copies; spinning programs, a taken program that ends, a pinned spinner, and a soak). x86-64 behaviour unchanged. **Left:** WA2d, folded into WA4b: parallel Workers (`HOST_THREADS` true) and the copy merge they need; signal handlers in programs; a copy sync is one host call per copy under the registry's lock, a stretch with interrupts off bounded by the bytes a Worker's copies hold (`portability.md`, Left 4). | The Messenger suites and a boot that reaches the service-ready markers, read from the trace ring. |
| **WA3** Pixels and input | The compositor on a canvas, the login screen, pointer and keyboard. **WA3a done:** the Worker runner in a page (`host/port.mjs`); the framebuffer's writers report their rows (`platform::framebuffer_written`, compiled away on the PC) and the page copies the damaged rows to a canvas on one animation frame, woken by `Atomics.waitAsync`; the page's keys (set-1 scancodes), buttons and wheel (PS/2 packets) and absolute pointer (`ABS_MOTION`) through a ring and a bell, drained at the tick and by a sleeping Worker's interrupt; the gate's stack reserve from the host; the harness `tools/wasm/browser.py` (headless Chrome or Edge over the DevTools protocol, or Firefox over WebDriver BiDi: `xuid` and two `xdemo` windows, a move, a click and typed keys reaching `inputd`, the canvas equal to the framebuffer, two PNGs through `pngstats.py`, judged by `browser_judge.py`; in `wasm.yml` with the runner's Chrome and Firefox; passing in Chrome 159 and Firefox 163 on Windows, where Firefox needed its stack overflow, an `InternalError`, read as the program's trap); the page's stack reserve swept in both; the suite at 817 pass, 0 fail, 1063 skipped (sixteen wasm cases and two neutral ones, one of which forks and is skipped here). x86-64 behaviour unchanged. **WA3b done:** the page's kernel built as a desktop's (no demo clients); `logind`, the greeter and LazyShell (WASI, 2.7 and 3.3 MB) on the page's volume; logins graphical on `wasm32` (the console login's BusyBox shell cannot run there); a built-in's preopens from its registry row (`AppSpec::dirs`, `pkgstore::preopens::fixed`: LazyShell gets the home, `/apps`, `/system/share`, `/system/etc`); the driver clicks by `UI:RECT` names (`host/pointer.mjs`); the script types a wrong password (refused, `bad-secret`) and the right one, and launches the five core packages from the Start menu; judged with five PNGs through `pngstats.py`, read; in Chrome 159 and Firefox 163: the login screen 1.0 to 1.7 s after the page opened, the desktop 142 to 178 ms after Log in, LazyShell 21.5 MiB, the greeter 4.2 MiB (portability.md, "What WA3b changed"). the evidence boot's `inputd` trace names no key typed into a program that takes passwords (`INPUTD:TEXT secret`; the judge fails on a password's character). **Left:** the console login's keys are still traced; logout and setup not driven in the page; Safari untested (no Safari on the Windows host); the `wasm.yml` browser steps not yet run on a Linux runner; the `run_demo.py`/launcher wiring of 5.5 not done (`portability.md`, "What WA3a changed"). | A headless browser screenshot checked with `tools/screenshot/pngstats.py`, and a scripted login; the PNG is read, not assumed. |
| **WA4** Apps | The WASI personality; `xui-app` and `lrplay` built for it; the core packages that need no fork (Settings, Docs, Paint, Picture Viewer, a LazyRAD form). Packages carry `arch = "wasm32"`. **WA4a done:** the WASI preview 1 personality (`libs/wasiabi`; the kernel's `wasi_*` exports and `process/linux/wasi/`, on the Linux personality's handlers); `wasmprog`'s WASI contract (an imported shared memory, the served imports of their exact types, a start function); `spawnv` preopens (`process/preopens.rs`, `lazyos_sys::spawn::spawnv_preopens`); the target table's wasm32 `linux` triple, `wasm32-wasip1-threads`; the boot's first `std` program, `stdcheck` (`tools/wasm/fixtures`), started by `init` as `user` with `/tmp` and judged; ten wasm cases (each call family, the refusals, the preopen's containment, files and directories, the path walk, resumed listings, `random_get`'s turns, the preopen blocks, the kind a personality takes, a spawn/exit soak) and host tests. x86-64 behaviour unchanged. **WA4b1 done:** threads of a WASI program (`wasi.thread-spawn` a task of its process whose Worker runs the program's module on its shared memory), their waits in the kernel (the loader routes every `memory.atomic.wait`/`notify` to `lazyos.atomic_*`, parked on the futex queue: 69 sites in `threadcheck`, 19 in `stdcheck`), buffer copies counted per program memory and put at the end of a memory the program grows itself, an app's memory capped at 256 MiB (`limits::WASI_MEMORY_MAX`); the boot runs `threadcheck` as `user` (judged; it passes in Node, Chrome and Firefox); eleven wasm cases (spawn and join, a contended lock, a ping-pong, a wait's answers and traps, five endings, a soak of 1056 threads; copies beside the program's growth, across threads, at the cap, a soak), the suite then at 839 pass, 0 fail, 1063 skipped. x86-64 behaviour unchanged. **Architecture review** (merged beside WA4b1): a program holding buffer copies that spins past 200 deadline periods (2 s) is killed by the timer when it is its program's only thread, and taken (its program left running, `PROC:WASM:OVERRUN`) when its program has other threads; a native program's load reserves its declared maximum memory against its uid's quota (at most 64 MiB, `user/build.rs` links with it), so growing it charges nothing more; merged with WA4b1, a WASI program's maximum is clamped to 256 MiB and not reserved: the loader routes its `memory.grow` to the kernel, which charges the initial memory at load and each growth (its own or a copy's at the memory's end) when it happens, so six apps declaring 256 MiB each start under a 64 MiB quota; the host compiles a module when it starts, not when it loads (a thread's Worker gets the compiled module from its creator); `spawnv` refuses preopens before reading their words where they are not allowed; the review alone took the suite to 858 pass, 0 fail, 1046 skipped (WA4a: 828 pass, 1063 skipped), with 13 new cases (and 3 renamed) and 17 cases moved off the skip list; with WA4b1 the suite is at 877 pass, 0 fail, 1047 skipped ("What the architecture review changed" and "Merged with the review" in `portability.md`). **WA4b2 done:** `on_lazyos` true for WASI (the Rhai `gate`, `Pollable`), `xui-app`'s kernel code under `cfg(lazyos_os)` (Linux or WASI: the backend's call lane and wake-up, `notify`'s `Watch`, Settings' version from `/proc/version`, the descriptor code), files and directories a WASI program creates 0600 and 0700 (`wasm_wasi_creates_private`); `tools/wasm/apps.py` builds every `xui-app` bin but `xui-term` and `lrplay` and the LazyRAD IDE (39 modules, 2.5 to 7.7 MB, all past the loader and its wait routing), both linked with the 256 MiB maximum; the page's volume carries the Calculator, which `init` starts as `user` with `--client` and no preopen: up 219 ms (Chrome) and 383 ms (Firefox) after its spawn line, 3.9 MiB of memory, `7 + 2 =` clicked and `CALC:RESULT:9` judged with the canvas equal to the framebuffer. x86-64 behaviour unchanged. **WA4c done:** a `wasm32` package names a `.wasm` module (`lazypkg`, `pkgbuild`); `tools/wasm/packages.py` packs Calculator, Docs, Paint, Picture Viewer (`lrplay`) and Settings for `wasm32`; the page's volume carries them and `pkgd` provisions them with their labels; `init` derives a WASI app's preopens from its stored manifest (`pkgstore::preopens`: the install directory and one directory per `files` rule, no root) and, once `pkgd` is done, starts `messengerctl launch-core` as `user`, which launches each through `init.Launch` (label stamped, `LABEL:DENY` traced and judged fatal); the browser harness requires every app's launch, label, `UP` and memory, in Chrome and Firefox: up 118 to 1094 ms after the launcher, 3.9 MiB (Calculator) to 60 MiB (Picture Viewer). x86-64 behaviour unchanged. **WA3b** replaced the launcher with LazyShell's Start menu: each of the five is launched from it, `UP` 110 to 431 ms after its row was clicked, no `LABEL:DENY`, the five and LazyShell charged about 150 MiB of `user`'s 343 MiB quota (their memory and modules, not their 256 MiB maxima). **Measured in WA5** ([`perf/wasm-vs-try.md`](perf/wasm-vs-try.md)): the apps' modules 2.7 MB (Calculator) to 6.2 MB (`lrplay`), their packages 1.1 to 2.7 MB; `UP` 115 to 446 ms after the menu row was clicked in Chrome 159 and Firefox 163; each app's own memory 3.9 to 60 MiB at its first frame, and opening all five adds about 24 MiB per app beyond that to Chrome's resident memory and about 72 MiB to Firefox's (the Worker, the compiled module, the copies). **Left:** process spawning from an app, the modes WASI cannot set, Files, open-with preopens ("What WA4b2 changed", "What WA4c changed"). | `core_apps.json` adapted to the browser harness; every launched app reports `UP`. |
| **WA5** Measure and decide | Bundle size, time to login, frame time while dragging a window, against the QEMU-on-WebAssembly `/try/` bundle. **Done:** `tools/wasm/perf.py` runs the browser harness's judged script (five runs in Chrome, seven in Firefox), adding a title-bar drag of Settings (750 moves 16 ms apart, `host/drag.mjs`), every canvas draw of it (`web/perf.mjs`), the browser's process memory (`host/memory.mjs`) and a shot after the drag, and sizes the bundle. Native page: 10.3 MB brotli (12.7 MB gzip; the kernel stripped of its DWARF, which passes the gate too), the login screen 1.05 to 1.27 s after the page opened, the desktop 155 to 169 ms after Log in, apps 115 to 446 ms; the drag repainted once per move (306 to 314 repaints in 5 s at 62.5 moves a second, 2.5 ms each); input to the next canvas draw p50 6.2 to 9.6 ms; 858 to 926 MiB of Chrome and 1,294 to 1,331 MiB of Firefox (private resident) with five apps and 24 Workers. `/try/`, measured on its pinned 105 MB bundle by `tools/wasm/try_perf.py` (served on localhost, driven from LazyShell's Start menu, the same drag and memory figure; five runs in Chrome, three in Firefox): its desktop 20.6 to 32.5 s after the page opened in Chrome (34.1 to 41.7 s in Firefox), Calculator, Docs, Paint and Settings 3.7 to 26.4 s, the drag repainted once per eight moves (35 to 39 repaints in 5 s, about 125 ms each), 1,879 to 1,899 MiB of Chrome at the desktop and 2,218 to 2,232 MiB with four apps; in Firefox its emulator ran out of memory while the second app started (3 of 3 runs). **Decision:** both, the native page the default, the QEMU bundle linked as the full desktop (Terminal, every app, network; a warning for Firefox until its failure there is fixed). **Left:** the publish build (trimmed paths), a COOP/COEP service worker for Pages, `pages.yml`; Safari and a visible tab; a login race in LazyShell (`SHELL:ICONGEOM:FAIL` on the reaped login window, 3 of 10 earlier Firefox runs); `/try/`'s out-of-memory failure in Firefox ([`perf/wasm-vs-try.md`](perf/wasm-vs-try.md), "Next steps"). | A table in `docs/perf/`, and a decision on what `/try/` serves. |

New front-end wiring follows the existing rule: `LAZYOS_ARCH=wasm32`, a
`run_demo.py --arch wasm32` that builds and serves the page locally, and a
control on the GUI launcher's Advanced tab with catalog tests.

### 5.6 WA0a results

The prototype is `tools/wasm/spike/`: a kernel module and a program module in
Rust (`no_std`, `wasm32-unknown-unknown`, shared memories), a hand-assembled
two-memory copy module, and a JavaScript host. It ran on Node 24.15 (V8), in
a cross-origin isolated page in Chromium 156, and on Bun 1.3.3, whose engine
is JavaScriptCore and so a rough stand-in for Safari. Firefox 163 ran the
same page later (stage WA3a, headless over WebDriver BiDi: the Firefox
column below, `results/firefox-163-page.json`); Safari was never tested,
as no Safari runs on the Windows host. The machine is a 24-thread Windows desktop that
was not idle, so read the timings as sizes, not as benchmarks; the raw
reports are in `tools/wasm/spike/results/`.

**The model works.** In all four engines: one kernel instance per Worker on
one shared memory, each with its own stack and thread-local block set by the
host before its first call; the task's identity in kernel thread-local
storage, which the program module cannot reach; the program's syscall import
wired straight to the kernel instance's export; a blocking receive in
`memory.atomic.wait`; out-of-range user addresses refused before the copy.

| Cost (median) | Node (V8) | Chromium page | Bun (JavaScriptCore) | Firefox page |
|---|---|---|---|---|
| Syscall, direct import, with the entry lock | 30 ns | 26 ns | 25 ns | 25 ns |
| The same without the entry lock | 17 ns | 15 ns | 14 ns | 13 ns |
| The same call routed through a JavaScript function | 54 ns | 51 ns | 69 ns | 86 ns |
| Syscall with four tasks contending for the entry lock | 550 to 590 ns | 480 to 510 ns | about 1,000 ns | 390 to 420 ns |
| Round trip: send, then block until a task in another Worker answers | 0.9 µs (p99 1.7) | 1.2 µs (p99 1.8) | 1.2 µs (p99 1.9) | 0.6 µs (p99 1.0) |
| Copy in 64 bytes, helper module / JavaScript | 30 / 49 ns | 28 / 45 ns | no helper / 72 ns | 31 / 35 ns |
| Copy in 4 KiB, helper module / JavaScript | 60 / 121 ns | 41 / 136 ns | no helper / 83 ns | 82 / 92 ns |
| Copy in 1 MiB, helper module / JavaScript | 13 / 21 µs | 13 / 27 µs | no helper / 13 µs | 22 / 22 µs |
| Present a full 1920x1080 surface (one copy) | 0.35 ms | 0.32 ms | 0.39 ms | 0.29 ms |
| Present a full 2560x1440 surface (one copy) | 1.3 ms | 1.5 ms | 0.8 ms | 1.0 ms |
| Present a 400x300 damage rectangle | 0.013 ms | 0.009 ms | 0.021 ms | 0.013 ms |
| Compositor copy inside kernel memory, 2560x1440 | 0.6 ms | 0.6 ms | 0.4 ms | 0.9 ms |

For scale: the x86 kernel's own syscall and IPC round-trip figures are in
`docs/perf/report.md`; the numbers above are the floor this backend adds, not
a comparison, since the spike's syscalls do almost nothing. Firefox's
`performance.now()` is coarser than Chromium's even in an isolated page,
so its copies of 64 KiB and more read one quantized figure for both
paths: multi-memory works there, but the helper's gain is not
measurable from the page.

**Kill.** All four cases behave as designed, ten rounds each on V8, and the
kernel keeps working afterwards with every task reaped.

| Victim | How it is caught | Time until it is gone |
|---|---|---|
| Spinning in its program | `user` to `killed`, Worker terminated by the page | 2.2 ms on Node; in the page the terminate call returned within 0.1 ms (Chromium) and 0.06 to 0.08 ms (Firefox, ten of ten caught in the program), and a page cannot observe the thread's end |
| Blocked in a receive | `kernel` to `dying`, woken, leaves at syscall return | 0.11 to 0.14 ms |
| Looping on syscalls | usually `dying`, since it is queued on the entry lock the killer holds | 0.10 to 0.12 ms |
| Marked `killed`, Worker left alive | parks at the gate; its entry count stops | not applicable |

On Bun, terminating a Worker that spins in WebAssembly had not finished after
two seconds in three tries out of three. That is Bun's Worker implementation
and says nothing certain about Safari, but it means the first row must be
tested in Safari before WA3. (Still open after WA3a: Firefox terminates a
Worker spinning in WebAssembly as Chromium does, every round, but no
Safari is at hand on the Windows host, so Safari has run neither the
spike nor the page.)

**Scale.**

| Measure | Node | Chromium page | Bun | Firefox page |
|---|---|---|---|---|
| Tasks started one after another before a refusal | 512 asked, 512 running | **118, then "could not allocate memory"** | 128 asked, 128 running | 128 asked, 128 running (none refused; 512 not asked: host memory) |
| WebAssembly memories a page may hold (probe) | not probed | **124** shared or private, any size; **61** if 64-bit | not probed | **999** of any 32-bit kind, then "out of memory"; 64-bit: 2000 asked, none refused |
| Empty Workers started (probe) | 128 | 400 in 0.5 s | 128 | 400 in 0.3 s |
| Resident memory per empty Worker | 12 MB | not measurable from the page | 28 MB | not measured |
| Resident memory per task | 12 MB plus the program's own data | not measurable | not separated | not separated: the browser's processes grew about 14 MB a task (1.1 to 2.9 GB at peak), the size of the spike program's 15 MB frame buffer |

The per-task memory is the Worker itself: a task added about 0.4 MB to an
empty Node Worker once the program's 15 MB test buffer was taken out. Twelve
megabytes a thread is the price of this model on Node.

**What a desktop needs.** Counted on a booted x86 desktop image (QEMU,
`--desktop --dbgd --no-webd`, logged in, task list read over `dbgd`; threads
are the tasks the kernel names `thread`):

| Desktop | Tasks | Processes | Threads |
|---|---|---|---|
| Idle after login (LazyShell, the tray apps) | 30 | 27 | 3 |
| Twelve apps open (Terminal, Files, Settings, Writer, Paint, Docs, Calculator, System Monitor, Editor, PDF, Archiver, About) | 49 | 40 | 9 |

Firefox refuses no task for memories: it holds 999 32-bit memories, so
what stops it first is the host's memory. A first run that asked 512
spike tasks was stopped with the content process at 8 GB and growing:
each spike program's memory holds its 15 MB frame buffer, so the run
says little of Firefox's own cost a task.

So a busy desktop is about a third of Chromium's 124 memories, and at 12 MB a
Worker it would cost about 0.6 GB of Workers on Node's figure. Both limits
leave room; neither needs option (b) of 5.3 to get under. The count leaves
out what the port leaves out (webd and WebKit, USB, sound and Wi-Fi drivers)
and includes `dbgd` and the network driver, which it would not run. Apps
start threads on demand, so a desktop doing work will have more than nine.

**Canvas.** `ImageData` refuses a view of shared memory in Chromium (and in
Firefox, where the two steps cost 0.32 and 0.54 ms at 1920x1080, 1.0 and
1.5 ms at 2560x1440, and 0.04 ms for the 400x300 rectangle), so the
framebuffer reaches the canvas through one more copy than the plan counted:
out of shared memory (0.6 ms at 1920x1080, 1.9 ms at 2560x1440), then
`putImageData` (2.7 ms and 4.9 ms). A 400x300 damage rectangle costs 0.2 to
0.4 ms for both steps. A full-screen repaint at 2560x1440 is therefore about
9 ms from the app's present to the canvas, inside a 16.7 ms frame but more
than half of it; damage-driven repaints are well under a millisecond. Drawing
from a Worker through an offscreen canvas or a texture upload was not tried.

**Toolchain facts, as found on the pinned nightly (2026-09-25).**

- Shared memory for a `no_std` crate needs the linker options spelled out
  (`--import-memory`, `--shared-memory`, and the exports of
  `__stack_pointer`, `__wasm_init_tls`, `__tls_size`, `__tls_align`,
  `__tls_base`); rustc adds none of them for `wasm32-unknown-unknown`.
- The shipped `core` links against shared memory, but it is compiled without
  atomics, so the spike rebuilds it with `-Zbuild-std`. The kernel should do
  the same.
- `-C target-feature=+atomics` prints a warning that it will become a hard
  error (rust-lang/rust issue 162235). The port will need a target
  specification of its own, or a target that has atomics built in, before
  that lands.
- `wasm32-wasip1-threads` installs with `rustup target add` and its `std`
  has threads.
- Multi-memory works in V8 and in SpiderMonkey (Firefox 163) and is
  rejected by Bun's JavaScriptCore ("at most one Memory section"). The JavaScript copy path is required as a fallback;
  on V8 it costs up to twice the helper for large copies.
- Stack switching (JavaScript Promise Integration) was not needed.

## 6. What WebAssembly cannot validate

WebAssembly deletes page tables, trap frames, the interrupt controller and
IPIs, so a design tested only against x86 and "no MMU" could still be x86 in
disguise. Each seam is therefore checked here against two real architectures.
The A-stage that builds a seam re-reads its row before merging.

| Seam | x86-64 | aarch64 | riscv64 | WebAssembly |
|---|---|---|---|---|
| S1 mask | `cli`/`sti`, RFLAGS.IF | DAIF bits | `sstatus.SIE` | nothing to mask |
| S2 cycles | TSC, calibrated | `CNTVCT_EL0`, frequency given | `time` CSR, frequency from the device tree | page clock |
| S3 CPU-local | `%gs` base | `TPIDR_EL1` | `tp` | instance global |
| S6 tables | 4 or 5 levels, one root, software bits 9 to 11 and 52+ | 3 or 4 levels, **two roots** (user and kernel), different software bits | Sv39 or Sv48, one root | memory handle |
| S6 flush | `invlpg`, IPI shootdown | `TLBI`, broadcast in hardware | `sfence.vma`, IPI or SBI call | nothing |
| S7 syscall | `int 0x80`, `syscall` | `svc` | `ecall` | import call |
| S7 frame | 15 registers plus `iretq` frame | 31 registers, `ELR`, `SPSR` | 31 registers, `sepc`, `sstatus` | none |
| S7 thread pointer | `FS_BASE` MSR | `TPIDR_EL0` | `tp` | instance global |
| S7 FP state | XSAVE area, size from CPUID | 32 vector registers, optional SVE | F/D registers, optional vector | none to save |
| S10 controller | I/O APIC, local APIC, MSI address `0xFEE…` | GIC, MSI through an ITS | PLIC or AIA | doorbell |
| S11 bus | ports or ECAM | ECAM, device tree or ACPI | ECAM, device tree | none |
| S12 hand-off | `bootloader_api`, ACPI RSDP | UEFI or device tree | device tree, SBI | page start-up |
| S13 start, IPI | INIT/SIPI, APIC IPI | PSCI, GIC SGI | SBI HSM, SBI IPI | new Worker, notify |

Consequences already folded into section 3: `AddressSpace` is opaque rather
than "the root's physical address" (aarch64 has two roots); the backend's
`flush(space, range, targets)` takes the target set `mem/tlb.rs` chose (the
S13 row) and reaches those CPUs its own way, an IPI on x86-64 and a
broadcast `TLBI` on aarch64; software
leaf kinds are an enum, not bit positions; `Handoff.firmware` is an enum of
ACPI or device tree; the cycle counter comes with its frequency instead of
assuming calibration; `FpState` has a size known only at boot. The seams that
exist only because of WebAssembly are `exec::HOST_THREADS`,
`mem::ALIASED_MAPPINGS` and copy-only user access; the first two are
capabilities a real port leaves at their x86 values, and the third is a
tightening x86 keeps. (WA2a's one-Worker-at-a-time backend leaves
`HOST_THREADS` at its x86 value too; the parallel Workers of 5.2 set it.)

## 7. Risks

| Risk | Mitigation |
|---|---|
| A hot path gets slower through a seam (S1, S3, S6, S7). | Static dispatch only; disassembly checks in A1; the perf harness on fresh volumes for every **perf** stage; a stage that regresses does not merge. |
| A3 breaks memory accounting or COW in a way a boot does not show. | Split per caller; the contract soak checks frame counts; the monkey and package-install sessions run before merge. |
| The abstraction is shaped by WebAssembly's gaps and gets in the way of a real port. | Section 6; rule 2 keeps the odd cases as named capabilities, not as the default interface; the `null` backend is also checked for aarch64. |
| The shared buffer decision (5.3, item 1) forces changes in Messenger or xui semantics. | Decided in WA0a; the capability is visible to `ipc/shared` only, and the Messenger wire format does not change. Event rings still need their design (open question 2). |
| A desktop needs more processes than one page may hold memories for (about 124 in Chromium, 5.6). | A desktop with twelve apps open runs 40 processes (5.6), a third of the limit. Cap `task_max` near 100 so the kernel refuses a spawn cleanly before the engine does; option (b) of 5.3 stays in reserve. |
| A Worker per thread costs about 12 MB on Node, and the page's figure is unknown (5.6). | The same desktop runs 49 tasks, about 0.6 GB on Node's figure. Cap thread pools in the xui runtime on this target. Measured in WA5: the page's desktop with five apps runs 24 Workers in 858 to 926 MiB of Chrome (private resident, every process) and 1,294 to 1,331 MiB of Firefox; each app adds about 24 MiB (Chrome) or 72 MiB (Firefox) beyond its own memory; `/try/` holds 2,218 to 2,232 MiB of Chrome with four apps on the same figure ([`perf/wasm-vs-try.md`](perf/wasm-vs-try.md)). |
| Safari behaves differently from what was tested: multi-memory, terminating a spinning Worker, memory limits. | The JavaScript copy fallback exists. Firefox 163 ran the spike and the WA3a page (5.6): multi-memory works, a spinning Worker ends, 999 memories; its one difference, a stack overflow thrown as `InternalError`, is handled. Safari, not available on the Windows host, is still to run both. |
| A 32-bit kernel uncovers hundreds of width bugs. | Measured in WA0b: the compiler finds none, clippy finds 323 casts to `usize`; a hand-read sample found 28 real, none unsafe, and at most about 100 could be (5.3, item 2). WA1 fixes them with checked conversions and watches the count with `check_targets.py --casts`; the 64-bit memory kernel stays the fallback at the cost of Safari. |
| Long-lived branches rot against a fast `main`. | Stages are small PRs behind the ratchet; A5 to A8 run in parallel on disjoint files; the lint stops new leaks landing during the work. |
| The entry-lock kernel is not on `main` in the form WA1 needs, or later SMP stages add a path that assumes a real interrupt mask. | WA1 starts after S8.3 is complete; step 1 does not depend on it. From WA1 on, the WebAssembly suite runs in CI, so an SMP change that breaks the Worker model fails there. |
| The apps need more of the Linux interface than a WASI personality gives (5.3, item 3). | Sized in WA0a: 44 of 45 packages type-check; the 26 files with LazyOS-only code are the known work of WA4. |

## 8. Open questions

1. Should a host-thread backend (`std` threads on Linux, the same model as
   Workers) come before WA1? It would give the kernel its first host run under
   a thread sanitizer, which the SMP plan's G4 also wants, for little extra
   code.
2. Do `xuid` and the surfaces keep one code path under option (a) of 5.3, or
   does the compositor need a "copied surface" mode of its own? And what
   replaces an event ring that both sides read without a syscall: a
   syscall per batch, or a ring in kernel memory drained by copy?
3. Which third-party C programs are worth a WASI build in WA4 (Doom is the
   obvious candidate), given the zig toolchain already in use can target it?
4. Is ECAM in A6 justified on its own, or
   should the bus interface ship with one implementation until a port needs
   the second?

## 9. Sources for the WebAssembly facts

Checked in December 2026. What the spike measured itself is in section 5.6.

- [Memory64 support table](https://caniuse.com/wf-wasm-memory64) and
  [Is Memory64 actually worth using?](https://spidermonkey.dev/blog/2025/01/15/is-memory64-actually-worth-using.html)
- [JavaScript Promise Integration support table](https://caniuse.com/wf-wasm-jspi)
  and [the V8 introduction](https://v8.dev/blog/jspi)
- [Rust platform support](https://doc.rust-lang.org/rustc/platform-support.html)
  and [the `wasm32-wasip1-threads` target page](https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-wasip1-threads.html)
