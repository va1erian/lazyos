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

Status: plan only. Nothing here is built. The numbers in section 2 come from a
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
  day one. WA5 measures the native port against it and only then decides.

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
| TSC clock (`arch::clock`, `_rdtsc`) | 39 and 16 | `task`, `block`, `perf`, `serial`, `sync`, `entropy` |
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
| S2 Time | `time::cycles()`, `time::cycles_to_ns()`, `time::monotonic_ns()`, `platform::wall_clock()` | `_rdtsc`, `arch::clock`, `arch::rtc` |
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
| S13 CPUs | `smp::{count, start(cpu), ipi(cpu, kind)}`; shootdown policy stays in `mem/tlb.rs` over `ipi` | `arch/smp/*` called from `mem` and `task` |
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
x86-64 triples in `tools/` and `build_support/`. A0 records the baseline;
each stage lowers it; A9 sets it to zero and deletes the baseline file. It
joins the "before you push" list in `AGENTS.md`.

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
| **A6** Machine | S10, S11, S12. Drivers in the kernel take a `platform::pio` handle or do not build for a machine without one. PCI configuration goes through `platform::bus`, with ECAM added beside mechanism 1 as the second implementation that keeps the interface honest on real hardware. `Handoff` replaces `BootInfo`. | Medium. A boot on real hardware as well as QEMU. |
| **A7** CPUs | S13. `mem/tlb.rs`, `sync/entry*` and `task/{idle,kick}.rs` call `smp::ipi` and `cpu::local()`. | Medium; follows the SMP plan's own gates (`-smp 2/4`, chaos sweep). **perf** |
| **A8** Programs and build | One target table (`build_support/target.rs`, mirrored for Python in `tools/lazyos_target.py`) holding the kernel triple, the user triples, the QEMU binary and the C toolchain flags; `LAZYOS_ARCH` selects a row (default `x86_64`). `lazyos-sys` gets `raw/<cpu>.rs`. A `user::entry!` macro replaces the hand-written `_start` of each binary (about 64 files). Package manifests gain `arch`, and `pkgd` refuses a mismatch. Third-party recipes take a "portable" mode (OpenSSL `no-asm`, JavaScriptCore C loop, simdutf fallback). The GUI launcher and `run_demo.py` gain the switch. | Wide, shallow. |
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

The recommended model, to be confirmed by the WA0a spike:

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
- **Interrupts are doorbells.** One kernel Worker with no program sleeps on a
  doorbell word with the next timer deadline as its timeout. The page's main
  thread writes input events to a shared ring and notifies it; that Worker
  enters the kernel like any other CPU and runs the handler. Nothing polls.
  `poll_point` is a no-op, and `IRQOFF:MAX` reports the longest stretch a
  Worker kept the others out of the kernel.
- **Killing a task never interrupts kernel code.** Terminating a Worker that
  is inside a syscall would leave kernel locks held for ever. Each task has a
  state word (`user`, `kernel`, `killed`) in kernel memory. Syscall entry
  moves `user` to `kernel` with a compare-and-swap and return moves it back;
  the killer moves `user` to `killed` and only then asks the page to terminate
  the Worker, and reaps the task from its own thread. A task found in `kernel`
  gets a pending kill it honours at syscall return, and a syscall entry that
  finds `killed` parks until the Worker is gone.
- **User memory access goes through the seam.** The kernel cannot address a
  program's memory with a pointer. `user_ptr` and `usermem` call
  `AddressSpace::copy_in` and `copy_out`, which the backend implements with a
  small helper module that imports both memories and copies between them (the
  multi-memory feature; Rust does not emit it, so the helper is hand-written
  WebAssembly). On x86 the same calls are the
  existing walk and `memcpy` (rule 3 of section 3.2).
- **The machine is the page.** `platform/web/`: console to the developer
  console and an on-page log, the framebuffer as a shared pixel buffer the
  main thread blits to a canvas at the display's refresh rate, input from DOM
  events, the block device as an in-memory image (later the browser's private
  file system), the clock from the page, entropy from the browser's generator.
  `devd` sees an empty bus; no hardware driver is built.

### 5.3 Decisions the spike must make

WA0 is a feasibility spike with exit criteria, because three choices decide
the rest and cannot be settled by reading. It has two halves. **WA0a** is a
standalone prototype outside the kernel plus the first and third decisions; it
can start today and gates A3. **WA0b** is the second decision, which needs the
neutral kernel of A9 to measure.

1. **Shared buffers.** Messenger `Buffer` fields, surfaces and event rings are
   one frame mapped into two address spaces. WebAssembly cannot do that.
   Options:
   (a) per-task memories, and a shared object becomes a private copy in each
   mapper with explicit transfer at the existing sync points (`present`, ring
   doorbells);
   (b) the kernel and the trusted native services share one memory and only
   apps are isolated;
   (c) one memory for everything, with isolation left to the browser.
   Recommendation: (a), because it keeps "no ambient authority" inside the
   guest; fall back to (b) if the copy cost on the compositor path is
   unacceptable. Never (c) outside a throwaway demo. Whatever is chosen, the
   capability `mem::ALIASED_MAPPINGS` is the seam the rest of the kernel sees.
2. **Pointer width.** The kernel is 64-bit in habit: `u64` addresses in
   structs and syscall arguments, `as usize` on file offsets. The 32-bit
   target is supported by every browser; 64-bit memories shipped in Chrome 133
   and Firefox 134, were still missing from Safari in the sources found, and
   are slower by design according to the SpiderMonkey team. Recommendation:
   32-bit programs, and measure the kernel both ways in WA0b (count the errors
   of a 32-bit `cargo check` after A9). A 32-bit kernel is work that no real
   64-bit port needs, so it must not leak back into the neutral code as
   anything but honest `usize` handling.
3. **The `std` target for apps.** xui apps use `std` on musl through the Linux
   personality, and musl has no WebAssembly port upstream. Recommendation: a
   third personality beside NATIVE and LINUX that implements the WASI
   preview 1 imports and its thread spawn, so apps build for
   `wasm32-wasip1-threads` (tier 2 with `std`). Its handlers reuse the neutral
   halves that A5 splits out of `process/linux/`. This is the least certain
   recommendation in the plan, because the apps use more than that interface
   offers. A count of files in `xui-app/` today: `std::process` 85,
   `std::os::unix` 18, `lazyos_sys` 17, `std::net` 16, `libc::` 10, and
   `epoll`, `eventfd` and `mmap` 4 each (the doorbell and shared-surface code
   of the runtime, plus `webd`). Sockets, child processes, `epoll` and
   `eventfd` do not exist in WASI preview 1. So the runtime's wait and wake
   path needs a native LazyOS replacement that both architectures use (the
   native wait-set syscalls, reached through `lazyos-sys`, which a WASI
   program can import beside the WASI functions), and each use of
   `std::process` and `std::net` has to be sorted into "goes through a
   Messenger service", "is only `exit`", or "this app is out". If the list of
   "out" is most of the desktop, the alternative is a custom `std` target for
   LazyOS, which is a larger project and would get its own plan.

The spike also confirms the toolchain facts this plan does not take on trust:
shared memory and atomics for a `no_std` kernel (whether `-Zbuild-std` is
required), multi-memory in the browsers and in Node, the state of stack switching in browsers (JavaScript Promise
Integration is stable in Chrome since 137 and was reported as landing in
Firefox and Safari during 2026; the model above does not need it), and prior
art such as the published ports of the Linux kernel to WebAssembly.

WA0a exits when:

- a two-Worker prototype shows a syscall round trip from a program module
  into a shared kernel module, a blocking receive woken from another Worker, a
  copy between two memories, a kill in each of the three task states, and a
  measured cost for each;
- a surface is presented through option (a) at desktop size, with the copy
  cost per frame measured, and the shared-buffer decision is written here;
- `cargo check` of `xui-app` for the candidate `std` target has been run and
  its failing crates are listed here with the sorting described in item 3.

WA0b exits when the 32-bit and 64-bit error counts of the neutral kernel are
recorded and the pointer width is chosen.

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
| **WA0a** Spike, before A3 | The prototype, the shared-buffer decision and the app target decision of 5.3, written into this document. | The WA0a exit list in 5.3. |
| **WA0b** Width, after A9 | The pointer-width decision. | The WA0b exit line in 5.3. |
| **WA1** Kernel in Node | `arch/wasm/` and `platform/web/`; the kernel boots to its suite under Node Workers. The suite is split into neutral cases and `tests/x86_64/`. | `python tools/wasm/run.py`: the neutral suite and the contract suites pass, same `TEST:` protocol. A new CI workflow. |
| **WA2** Native userspace | `user/` builds for the target through the A8 table. `init`, `messengerd`, `logd`, `confd`, `keyd`, `accounts` and the ext2 OS volume on a memory disk. | The Messenger suites and a boot that reaches the service-ready markers, read from the trace ring. |
| **WA3** Pixels and input | The compositor on a canvas, the login screen, pointer and keyboard. | A headless browser screenshot checked with `tools/screenshot/pngstats.py`, and a scripted login; the PNG is read, not assumed. |
| **WA4** Apps | The WASI personality; `xui-app` and `lrplay` built for it; the core packages that need no fork (Settings, Docs, Paint, Picture Viewer, a LazyRAD form). Packages carry `arch = "wasm32"`. | `core_apps.json` adapted to the browser harness; every launched app reports `UP`. |
| **WA5** Measure and decide | Bundle size, time to login, frame time while dragging a window, against the QEMU-on-WebAssembly `/try/` bundle. | A table in `docs/perf/`, and a decision on what `/try/` serves. |

New front-end wiring follows the existing rule: `LAZYOS_ARCH=wasm32`, a
`run_demo.py --arch wasm32` that builds and serves the page locally, and a
control on the GUI launcher's Advanced tab with catalog tests.

## 6. What WebAssembly cannot validate

WebAssembly deletes page tables, trap frames, the interrupt controller and
IPIs, so a design tested only against x86 and "no MMU" could still be x86 in
disguise. Each seam is therefore checked here against two real architectures.
The A-stage that builds a seam re-reads its row before merging.

| Seam | x86-64 | aarch64 | riscv64 | WebAssembly |
|---|---|---|---|---|
| S1 mask | `cli`/`sti`, RFLAGS.IF | DAIF bits | `sstatus.SIE` | entry lock |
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
than "the root's physical address" (aarch64 has two roots); `flush` takes a
range and a target set and lets the backend broadcast its own way; software
leaf kinds are an enum, not bit positions; `Handoff.firmware` is an enum of
ACPI or device tree; the cycle counter comes with its frequency instead of
assuming calibration; `FpState` has a size known only at boot. The seams that
exist only because of WebAssembly are `exec::HOST_THREADS`,
`mem::ALIASED_MAPPINGS` and copy-only user access; the first two are
capabilities a real port leaves at their x86 values, and the third is a
tightening x86 keeps.

## 7. Risks

| Risk | Mitigation |
|---|---|
| A hot path gets slower through a seam (S1, S3, S6, S7). | Static dispatch only; disassembly checks in A1; the perf harness on fresh volumes for every **perf** stage; a stage that regresses does not merge. |
| A3 breaks memory accounting or COW in a way a boot does not show. | Split per caller; the contract soak checks frame counts; the monkey and package-install sessions run before merge. |
| The abstraction is shaped by WebAssembly's gaps and gets in the way of a real port. | Section 6; rule 2 keeps the odd cases as named capabilities, not as the default interface; the `null` backend is also checked for aarch64. |
| The shared buffer decision (5.3, item 1) forces changes in Messenger or xui semantics. | Decided in WA0a, before A3 and before any port code; the capability is visible to `ipc/shared` only, and the Messenger wire format does not change. |
| A 32-bit kernel uncovers hundreds of width bugs. | Measured in WA0b; the 64-bit memory kernel is the fallback at the cost of Safari. |
| Long-lived branches rot against a fast `main`. | Stages are small PRs behind the ratchet; A5 to A8 run in parallel on disjoint files; the lint stops new leaks landing during the work. |
| The entry-lock kernel is not on `main` in the form WA1 needs, or later SMP stages add a path that assumes a real interrupt mask. | WA1 starts after S8.3 is complete; step 1 does not depend on it. From WA1 on, the WebAssembly suite runs in CI, so an SMP change that breaks the Worker model fails there. |
| The apps need more of the Linux interface than a WASI personality gives (5.3, item 3). | Sized in WA0a with a real `cargo check`; the wait and wake path moves to native syscalls on both architectures; a custom `std` target is the named fallback. |

## 8. Open questions

1. Should a host-thread backend (`std` threads on Linux, the same model as
   Workers) come before WA1? It would give the kernel its first host run under
   a thread sanitizer, which the SMP plan's G4 also wants, for little extra
   code.
2. Do `xuid` and the surfaces keep one code path under option (a) of 5.3, or
   does the compositor need a "copied surface" mode of its own?
3. Which third-party C programs are worth a WASI build in WA4 (Doom is the
   obvious candidate), given the zig toolchain already in use can target it?
4. Is ECAM in A6 justified on its own, or
   should the bus interface ship with one implementation until a port needs
   the second?

## 9. Sources for the WebAssembly facts

Checked in December 2026; WA0 re-checks them.

- [Memory64 support table](https://caniuse.com/wf-wasm-memory64) and
  [Is Memory64 actually worth using?](https://spidermonkey.dev/blog/2025/01/15/is-memory64-actually-worth-using.html)
- [JavaScript Promise Integration support table](https://caniuse.com/wf-wasm-jspi)
  and [the V8 introduction](https://v8.dev/blog/jspi)
- [Rust platform support](https://doc.rust-lang.org/rustc/platform-support.html)
  and [the `wasm32-wasip1-threads` target page](https://doc.rust-lang.org/nightly/rustc/platform-support/wasm32-wasip1-threads.html)
