# Portability: what is behind a seam today

**What it is.** The as-built record of uncoupling LazyOS from x86-64. The
design, the seams and the stage order are in
[`../arch-abstraction-plan.md`](../arch-abstraction-plan.md); this page says
what the tree looks like now and is updated by each stage.

**Stage reached: WA4b1 (WASI threads in the browser page); step 1 is done.** The WebAssembly backend runs WASI programs through WA4a and WA4b1 (the last two sections); WA4b2 is next. WA0b chose a 32-bit
kernel for WebAssembly from measurements of the neutral kernel and put
`UserAddr` in the copy seams (below, "What WA0b decided"). The neutral kernel builds
for CPUs with no backend yet against a `null` backend, CI type-checks it
for `aarch64-unknown-none` and `wasm32-unknown-unknown`, and the leak lint
counts nothing (below, "What A9 changed in behaviour"). Before that, after
the fixes of a review of A0 to A5 (below, "Review of A0 to A5"), the
x86-64 and PC code got a
home, a lint counts what is still outside it, and the interrupt mask, the
cycle counter, CPU-local state, the hardware random source, the
interrupt windows, the address-space layout, the kernel's address types,
the address space itself, the saved frame of every gate (the Linux
`syscall` one through `arch::trap::syscall` since A7), a user register
set, the first frame of a task and the context switch are neutral
interfaces (below). The Linux personality's handlers are neutral, and what
x86-64 Linux has of its own (syscall numbers, two structure layouts, the
signal frame, `arch_prctl`, the machine's name) is an ABI backend beside
them; program loading has its own two entry points. Since A6 the machine
around the CPU is behind seams too: the interrupt controller, the timers,
reset and power-off, port I/O, PCI configuration (with ECAM), the PAT and
the boot loader's hand-off (below, "What A6 changed in behaviour"). Since
A7 the CPUs are too (`arch::smp`: how many, starting them, IPIs), the
per-CPU state has a neutral home (`crate::percpu::Cpu`), the address space
is opaque to neutral code with one flush call in the backend, and `clone`
reads its creator's registers from the task's own frame (below, "What A7
changed in behaviour").

## The seams so far

Each is a module of the backend, re-exported by the facade, made of free
functions marked `#[inline(always)]`, so a call costs what the instruction
costs. Neutral code names only these, never the instruction or the
`x86_64` crate.

| Seam | Interface | x86-64 | Replaced |
|---|---|---|---|
| S1 interrupt mask | `arch::irq::{disable, enable, enabled, without, save -> Saved, restore, wait, halt}`; `unsafe take_pending` for the window | `cli`, `sti`, `RFLAGS.IF`, `sti; hlt`, `hlt`, `sti; nop; cli` | about 180 calls of `x86_64::instructions::interrupts` and `hlt` in 74 files; four hand-written save/restore pairs became `save`/`restore` |
| S2 time | `arch::time::{cycles, cycles_per_tick, cycles_to_ns, monotonic_ns, resolution_ns, missed_ticks, resync}` (a raw reading with interrupts off is `cycles_to_ns(cycles())`); `platform::{wall_clock, set_wall_clock}`; the tick count is the scheduler's, `task::TICKS` (read through `task::ticks()`) | `rdtsc`, the calibration and catch-up of the old `arch::clock`; the CMOS clock | `arch::clock` (renamed), the private `rdtsc` helpers outside the backend and `perf::rdtsc`, about 45 `_rdtsc` calls; `wallclock.rs`'s direct `platform::rtc` calls; `time::tsc_ns` and `arch::idt::TICKS` (the review) |
| S3 CPU-local | `arch::cpu::{local() -> &Cpu, id(), area(i), MAX_CPUS, init_local}`; since A7 `Cpu` is the neutral `crate::percpu::Cpu` (`index`, `online`, `current`, `space`, `entry_halt`, `preempt`, `irqoff`, `window`, `repr(C)`) | one `gs:[0]` load; the backend's `percpu::Area` wraps `Cpu` with `self_ptr` and the APIC ID before it and the `syscall` scratch, the IPI mailboxes, TSS, GDT and stacks after (`arch/x86_64/percpu/state.rs`) | `arch::percpu::current()` and friends outside the backend; since A7 the x86 fields of the old area-as-`Cpu` |
| S13 CPUs | `arch::smp::{count, start_all, schedule_all, stop_others, ipi(cpu, Ipi), serve_pending, START_PAGE, apply_config, PREFIX}` with `Ipi::{Preempt, Report}`; the suite's `run_on`, `start_on`, `finish_on`, `bring_up_for_test`, `start_aps_for_test`, `flushes_served` | `arch::mp` (`arch/x86_64/mp/`: the MADT, INIT-SIPI and the trampoline at `0x8000`, the TSC gates, the shootdown mailboxes); `Preempt` is a fixed IPI on vector `0x63`, `Report` an NMI | `arch::smp`'s x86 contents (now `arch::mp`) outside the backend: `mem/{mod,tlb,uspace}.rs`, `sync/{ticket,entry/imp}.rs`, `task/{idle,kick}.rs`, `main.rs`, `fs/bootcfg.rs`; the hang-report counter and `write_stack` (now `task::diag`); `smp::flush_others` (now the S6 flush) |
| S14 hardware random | `arch::cpu::hw_random() -> Option<u64>` | `RDSEED`, then `RDRAND`, `CPUID` asked once | the `CPUID`/`RDRAND`/`RDSEED` code in `entropy.rs` |
| S4 windows | `kernel/src/latency/{window, irqoff}` (neutral); `platform::window_poll()`; `platform::tick_poll()`, what the boot CPU's tick polls before it locks the task table | the PC drains the i8042 (`input::ps2::service`; at the tick `collect` then `dispatch`); the window tick is `arch/x86_64/window_tick.rs` | `arch::irq_window`, `arch::irqoff`; the tick's own `ps2` calls (the review) |
| S5 addresses and layout | `mem::layout::{PAGE_SIZE, PAGE_SHIFT, USER_TOP, SHARED_WINDOW, USER_END, KERNEL_BASE}` and `page_down`, `page_up`, `page_offset`, `is_page_aligned`, `is_user`, `is_user_range`; `mem::{PhysAddr, UserAddr}`; `mem::phys_view(addr, len) -> *mut u8` | `arch/x86_64/layout.rs` (4 KiB pages, PML4 entries 0..=254 private, 255 shared, the upper half from `0xffff_8000_0000_0000`); the bootloader's physical map; `arch/x86_64/addr.rs` converts to the `x86_64` crate's `PhysAddr` for its paging calls | the `x86_64` crate's `PhysAddr` outside the paging calls; `phys_to_virt` (75 calls); `FRAME_SIZE` and a dozen local `PAGE` constants; the five user limits (`usermem::USER_MAX`, `harden::USER_MAX`, `uspace::LOWER_HALF_END`, `loader::USER_LIMIT`, `fs_base::USER_FS_BASE_MAX`); `!0xfff`-style page arithmetic outside the page-table walkers, and since the review the `4096`/`0xfff` of `user_ptr::try_cstr`, the kill watch's stack scan and `tlb::Batch::finish` |
| S6 address space | `mem::AddressSpace` (opaque, `Copy`; since A7 neutral code sees only `NONE`, `generation`, `same_tables`, `tables_id`, `is_none`, `raw`, `from_raw`, and its encoding, the root table with a generation in the bits below it, is the backend's `aspace/space.rs`); `mem::aspace::{Leaf, Prot, Kind, Cache, Fault, Visit, Mapped, MapError, Span, Targets}`; the backend's `new_space`, `activate`, `loaded`, `flush(space, span, targets)`, `map`, `query`, `leaf`, `set`, `clear`, `for_each_leaf`, `destroy`, `clone_private`, `count_leaves`, `reclaim_empty`, `walk_all`, every one taking the handle; `mem::tlb` owns the flush policy (`shootdown`, `shootdown_all`, `local`, `Batch`); `mem::active_space()`; user memory through `user_ptr`'s copies and `with_user_bytes`, which validate a range and pace long copies, then move the bytes with the backend's `arch::aspace::{copy_user_in, copy_user_out, load_user, store_user, borrow_user, borrow_user_mut}` (the plan's `copy_in`/`copy_out`: `unsafe`, `#[inline(always)]`, their contract a range `user_ptr` validated, handed over as a `mem::UserAddr` since WA0b) | `arch/x86_64/aspace/` (`entry.rs` encodes and decodes a PTE, software bits 9, 10, 11 and 52 for `Cow`, `Mmio`, `Dma` and `Shared`; `walk.rs` single-address walks; `tree.rs` the range and whole-tree walks; `user.rs` the user copies, plain loads, stores and `memcpy` at the user address); `idt.rs` turns the `#PF` error code into a `Fault`, which `signal::deliver_fault` takes whole; `arch/x86_64/pagewalk.rs` (the kernel fault report, the spurious-fault classifier, `string_io`'s fixup) reads the loaded table through `aspace::chain` since A7, so the backend has one walker; `flush` is `invlpg` per page (everything past 64 pages) here and the shootdown to `targets.others`, and ignores `space`: x86-64 without PCID has one TLB context, so a flush drops the address from whatever table is loaded | `Task.pml4: u64` and every `u64` PML4 key (VMA lists, bump pointers, quota charges, device and shared-buffer mappings); `mem/pte.rs`; `OffsetPageTable`, `Mapper`, `PageTableFlags` and `PageFaultErrorCode` outside the backend; the second walker of `usermem.rs`; `kernel_space()` built from `CR3`; `try_bytes`, `try_bytes_mut`, `try_resident_bytes` and `bytes` (plan rule 3) |
| S7 traps and execution | `arch::trap::{TrapFrame, UserContext, sanitize_flags}`: a frame's `pc`, `sp`, `flags`, `user_mode`, `error_code`, `syscall_nr`, `arg(n)`, `set_ret`, `user_context`, `set_user_context`, `set_pc`; a context's `pc`, `sp`, `set_pc`, `set_sp`, `syscall_nr`, `arg(n)`, `ret`, `set_ret`, `restart_syscall`, `enter_handler`. `arch::exec::{new_context, new_thread_context, new_kernel_context, switch, resume, set_kernel_stack, save_user_state, load_user_state, inherit_cpu_state, forget, FRAME_BYTES}`; `arch::fpu` (`FpState`); `arch::tls::{get, set}`; for the `syscall` gate (since A7, was `arch::linux`) `arch::trap::syscall::{context, set_context, user_sp, set_entry}`, all on the task's own saved frame. Since the review: `enter_handler(pc, sp, ret, sig, rest)` takes the handler's return address (x86-64 ignores it: the restorer is already on the stack); the entry lock (`sync::entry`) takes whether a gate interrupted user mode, not a code segment; `arch::fault::Fault::delivery(pc)` maps an exception to the neutral `signal::deliver_exception(frame, sig, code, addr)`; `arch::trap::user_selectors()` and `arch::cpu::identity()` serve the ABI backend | `arch/x86_64/trap/` (`frame.rs`: three private layouts, the 15-register frame with and without an error code and the 7-register native one, read by word tables; `native.rs`: the `int 0x80` stub and `syscall_dispatch`), `arch/x86_64/exec/` (the 20-word first frames; `switch.rs`: `timer_isr`, `yield_isr`, `schedule_gate`), `fpu.rs`, `segs.rs`, `tls.rs` (`IA32_FS_BASE`), `trap/syscall/` (the `syscall` stub, and its frame as a `repr(C)` struct) | the three register structs (`Regs`, the 15-field per-CPU `UserContext`, `UserRegs`) and every word index of a saved frame outside the backend (`FRAME_RIP_INDEX`, `FAULT_RIP_INDEX`, `Exception::rip_index`, `frame_word`, `regs_from_frame`, `apply_regs_to_frame`); `task/{sys,fpu,segs,fs_base}.rs`; the stubs in `process/gate.rs` and `task/switch.rs`; `Task.rsp` and `Task.fs_base` (now `frame` and `tls`); `set_full_return`, `set_saved_register`, `set_user_return`, `saved_user_rsp`; since the review `signal::Exception` and the `signal::UserContext` re-export; since A7 `arch::linux` and the per-CPU `EntrySnapshot` `clone` read |
| S8 user ABI | `process::linux::abi`: `dispatch(nr, [args; 6])`, `restartable(nr)`, `send_flags(nr, args)`, `syscall_name(nr)`, `FUTEX`; `fill_stat`, `read_epoll_event`, `write_epoll_events`; `MACHINE`, `cpuinfo()`, `O_DIRECTORY`; the signal frame's `encode`, `decode`, `fpstate_pointer`, `read_fpstate`, `fp_frame_size`, `FRAME_SIZE`, `SIGRETURN_SP_OFFSET` (its byte offsets, `lf`, are re-exported to the suite only); the CPU's own psABI, which the native personality shares, is `arch::psabi` (`ELF_MACHINE`, `FOREIGN_ELF`, `RED_ZONE`, `STACK_ALIGN`, `CALL_BIAS`, `MIN_SIGSTACK`) with `fpu::{IMAGE_ALIGN, MIN_IMAGE}`; the native calling convention as `cpu` lines of `libs/lazyos-sys/abi/syscalls.abi`; since A8 the native personality's own backend, `process::native::abi` (the native signal frame's `encode`, `decode`, `FRAME_SIZE`), and `arch::trap::UserRegisters` for the ABI backends only | `process/linux/abi/x86_64/` (`table.rs`: the `syscall_64.tbl` numbering and argument order; `names.rs`; `structs.rs`: the 144-byte `struct stat`, the packed 12-byte `epoll_event`; `machine.rs`: `x86_64`, `/proc/cpuinfo` from `arch::cpu::identity()`, `arch_prctl`; `arch/x86_64/psabi.rs`: `EM_X86_64`, the 128-byte red zone, 16-byte alignment with `rsp + 8` at entry, `MINSIGSTKSZ` 2048; `sigframe.rs`, `fpframe.rs`: `rt_sigframe`, `sigcontext`, `_fpstate` and its `FP_XSTATE` markers); `process/native/abi/x86_64/sigframe.rs`: the 20-word native frame; `cpu x86_64` lines: `int 0x80`, `rax`, `rdi rsi rdx r10 r8 r9`, `rax`, `rcx r11` clobbered | the two `match nr` tables of `linux_dispatch` and `extra::dispatch`, `restartable`, `raise_sigpipe`'s numbers, `sys_dup`'s `nr == 32` and `futex.rs`'s `note(202, ..)`; `fill_stat`'s and `epoll.rs`'s offsets; `misc::sys_arch_prctl`, `"x86_64"` in `uname` and `/proc/version`, `procinfo`'s `CPUID`; `0x3e` in `elfhdr.rs`; `task/signal/frames.rs`'s `lf` offsets and register writes, `harden.rs`'s frame reads, `task/signal/fpframe.rs`; `Started.rsp` (now `sp`) |
| S10 interrupt controller | `platform::irq::{LINES, RESERVED, set_masked, is_masked, masked_keeps_request, requested, spurious_lines}`, `unsafe {eoi, spurious, reserved}` for the handler; for MSI `MsiTarget`, `MsiMessage { address, data }`, `msi_target()`, `msi_message(target, vector)`, `msi_eoi()` | `arch::irqchip` (the 8259 or, by default, the I/O APIC, issue #616), `pic`, the local APIC's ID and EOI, the `0xFEE0_0000` message window | `arch::irqchip`, `ioapic`, `pic` and `lapic` in `dev/{intx,irq,msi,msi_hw,throttle}.rs`, `input/i8042.rs` and their suites; `msi_hw::enable`'s raw address |
| Timer | `arch::timer::{program_deadline(next, now), deadline_available, stale_tick, set_local_tick, tick_held, set_tick_held}`, `unsafe end_of_tick` | `event_timer` (the APIC one-shot or TSC-deadline), `tick_source` (the PIT or APIC tick; the old `timer.rs`), the tick's line 0 at the interrupt controller | `arch::{event_timer, tick_timer, timer}` in `task/{sched,schedule,idle,irqwork}.rs`; suites that masked line 0 to hold the tick (`tests/lines.rs` now) |
| Power | `platform::power::{off_plan() -> OffPlan, OffPlan::describe}`, `unsafe reset() -> !`, `unsafe power_off(OffPlan) -> !`; `platform::init()` | the 8042 reset line, then a triple fault; ACPI S5 from the FADT and `\_S5` (`acpi_sleep.rs`), then QEMU's fixed ports, then a halt; `init` probes the i8042 | `process/power.rs`'s port I/O, `lidt`/`int3` and its `#[path]` ACPI module; the i8042 probe at the end of `arch::x86_64::init` |
| S11 port I/O | `platform::pio::{AVAILABLE, inb, outb, inw, outw, inl, outl, insw_bytes, Aborted}` | `arch::io`, `arch::string_io` | `arch::io` in ATA, legacy virtio, Bochs, the i8042 and PS/2, the 16550 and the device syscall's `pio` op |
| S11 bus | `platform::bus::{cfg_read(address, offset: u16), cfg_write, extended, SPACE}` | mechanism 1 below 0x100 (`bus/mech1.rs`); ECAM for 0x100..0x1000 (`bus/ecam.rs`) from the MCFG `libs/acpi` now parses, one bus mapped uncached on first use | `dev/pci.rs`'s 0xCF8/0xCFC code |
| S11 device memory | `mem::mmio::map_kernel(phys, len)` (uncached; the plan's `map_device`); `arch::aspace::{write_combine, is_write_combining, drop_stale_lines}`; `arch::cpu::under_hypervisor()` | `arch/x86_64/aspace/pat.rs`: PAT entry 7, `IA32_PAT`, `wbinvd`, the 4 KiB leaf walk from `CR3` | `mem/wc.rs`'s PAT, `wbinvd` and walk (it keeps `apply_policy`), `mmio::uncache_phys_map`'s `wbinvd` |
| S12 boot hand-off | `kernel_main(platform::handoff::Handoff)`: `memory` (`MemoryMap::regions()` of `Region { start, end, usable }`), `framebuffer` (base and `gfx::FrameBufferInfo`), `firmware` (`Firmware::Acpi { rsdp }` or `None`), `boot_media`, `ramdisk`, `phys_offset`; `handoff::adopt_firmware` | `platform/pc/handoff.rs`: `bootloader_api`'s config, entry point and `BootInfo`; `detect_media` (UEFI or BIOS from the loader's region kinds) | `BootInfo` in `main.rs` and `mem/mod.rs`; `bootloader_api`'s types in `boot_media.rs`, `console.rs`, `gfx*`, `display/bochs.rs` |
| S9 program image | `process::image::{validate(&impl Image) -> Headers, load(aspace, &impl Image, &Headers, reserved, uid, bias) -> Loaded}` | ELF64 through `elfhdr::read` and `loader::load_planned` (no x86 in either but `psabi::ELF_MACHINE` and its refusal message) | the loaders' direct `elfhdr::read`/`load_planned` calls (`load_segments`, the Linux loader and its interpreter) |

`user_ptr.rs` keeps the policy (the range check, the resident check, the
suite's trust flag, the `Fault` answers, the poll points between 64 KiB
pieces) and no longer dereferences a user address itself: every load,
store, copy and slice view is a call into `arch::aspace`. That is the
hottest path of the kernel (every syscall that takes a pointer), so the
calls are `#[inline(always)]` and do what `user_ptr` did; a perf A/B of
the change is due. The one difference in a test build's code is a debug
precondition: the user source of a piece copy is now `u64` arithmetic, not
a pointer `add`, so the standard library's check of that `add` is gone
(the range was validated before).

How the `syscall` gate fits `arch::trap` (A7): it saves its own frame
(a `repr(C)` struct on the task's kernel stack, `trap/syscall/mod.rs`)
rather than a `TrapFrame`, so it has its own accessors,
`arch::trap::syscall::{context, set_context, user_sp, set_entry}`, named
for what the kernel does with the in-progress call and not for Linux.
`clone` and `fork` take the creator's registers from that frame
(`context(0)`), as signal delivery and `rt_sigreturn` already did; the
per-CPU `EntrySnapshot` the stub wrote beside it is gone. The stub, its
MSRs and the suite's entry probe stay x86 (`trap/syscall/entry.rs`).

What is not neutral yet, and why:

- `Cpu` is neutral since A7 (`crate::percpu::Cpu`); `arch::cpu::local()`
  returns the `cpu` member of the backend's `percpu::Area`. The x86 members
  (`self_ptr`, the APIC ID, the `syscall` scratch, the IPI mailboxes, the
  TSS, GDT and stacks) and the `OFF_*` offsets the entry asm uses are the
  backend's and reached only from `arch/x86_64/`; the neutral fields keep
  their offsets from the area's start, so `timer_isr`'s one-byte test of
  `OFF_WINDOW_OPEN` is unchanged. `index` and `online` are `Cpu`'s now:
  every backend numbers its CPUs and knows which run.
- `cycles_per_tick` is the counter's frequency as the kernel uses it (one
  100 Hz tick), not a separate `frequency()`: about 35 callers turn it into
  a spin bound, and every backend has a counter with a known rate.
- `cpu::features()` of the plan is not there: the remaining `CPUID` users
  are the x86 mechanism itself (the PAT, in the backend since A6, and
  `mem/mmio.rs`'s physical width, still neutral code: no stage owns it
  yet), `arch::cpu::identity()` (what `/proc/cpuinfo` prints,
  for the ABI backend) and two x86-only tests. A neutral feature set comes
  when a neutral caller needs one.
- The tick still goes to the window through a `#[no_mangle]` symbol the x86
  timer stub calls; the window code itself has no x86 left.
- Two user limits, not one: `USER_TOP` ends the private window (program
  images, `mmap`, `brk`), `USER_END` ends everything a program may name,
  the shared-buffer window included. Pointer validation, the signal frame
  checks and the unmap/protect walkers stop at `USER_END`; folding them into
  `USER_TOP` would refuse every pointer into a shared buffer.
- `phys_view` promises only allocator frames. The PC code also reads
  firmware tables and device registers through it (`platform/pc/acpi_tables`,
  `refclock`, `arch/x86_64/lapic`, the AP trampoline, and since A6 the
  ACPI sleep registers in `platform/pc/acpi_sleep.rs`). All of that is
  backend code now; A6 did not give it a separate device mapping.
- Walkers of the *kernel* half: the PAT's walk is in the backend since A6
  (`arch::aspace::pat::leaf_4k`). It is not a seam: `mem/fbwindow.rs`
  calls it through `arch::aspace::leaf_4k` and gets a raw page-table entry
  pointer back, which the lint does not count (`aspace` is a seam module).
  Still neutral as well: `block::virt_to_phys` (a driver's buffer address
  for DMA) and `fbwindow.rs`'s leaf rewrite with `aspace::entry::encode`
  (counted by the lint's `backend` rule). A6 did not build the DMA interface; no stage of the plan
  names it yet.
- `USER_PML4_ENTRIES` and `SHARED_WINDOW_INDEX` are still re-exported for
  `uspace.rs` and `accounting.rs`, which turn them into the private window's
  end (`<< 39`). A backend with another tree shape names those ends itself;
  the neutral code needs only `USER_TOP` and the shared window's span.
- An address space has no read bit: `Prot` is `write`, `exec`, `user`, and a
  resident page under `mprotect(PROT_NONE)` stays readable, as it always
  has on this kernel. The neutral type makes the gap visible rather than
  closing it.
- The `page` hits left in `libs/` are device granules, not the CPU's page:
  NVMe and AHCI PRP and buffer pages, virtio's 4 KiB queue unit, NIC and
  Wi-Fi ring sizes, `membook`'s frame (asserted equal to `PAGE_SIZE`). They
  are counted until a DMA interface names them (not built in A6).

- The user-ABI backend lives in `process/linux/abi/`, not a crate-level
  `abi/`: the plan names it there, and every handler its table calls is
  `pub(super)` in a sibling module of `process::linux`, so the table moved
  with no visibility widened. `task::signal` reaches it for the frame
  (it already reached `process::linux` for spawning). What is the CPU's
  rather than Linux's (the red zone, the ELF machine and its refusal
  message, the stack alignment, `MINSIGSTKSZ`) is `arch::psabi` since the
  review, shared by both personalities.
- The signal frame's split is by trust: the backend only turns a register
  set into bytes and back. Placing the frame and its FP image, the
  user-range check before a frame is read, `sanitize_regs`, `fpu::load`'s
  sanitising and the `siginfo_t` (the generic layout) are in
  `task::signal`. The placement reads the CPU's numbers from the backend
  since the review: the FP image's alignment and minimum
  (`fpu::IMAGE_ALIGN`, `fpu::MIN_IMAGE`) and the stack's alignment and
  call bias (`psabi::STACK_ALIGN`, `psabi::CALL_BIAS`); the native frame's
  base is `frames::native_frame_base`. The FP image's reader (`read_fpstate`) moved with
  `fpframe.rs` and keeps its own gates (16-byte alignment, `MIN_FRAME_ADDR`,
  `is_user_range`); every read still goes through `user_ptr::try_read` and
  the image through `fpu::load`.
- The native signal frame (`build_native_frame`, `parse_native_frame`) is
  LazyOS's own ABI and was left: it is 33 of the lint's hits, register
  names in a frame layout that is the native ABI's per-CPU part, with the
  native programs' build (A8).
- What stays neutral because x86-64 uses the generic values: the `O_*` and
  `fcntl` flags (`asm-generic/fcntl.h`), but for `O_DIRECTORY`, the one
  the kernel interprets that arm64 overrides, which is the backend's since
  the review (`O_NOFOLLOW`, `O_DIRECT` and `O_LARGEFILE` differ too but
  the kernel does not interpret them), the terminal
  `ioctl` numbers, `statx`, `statfs`, `timespec`, `rusage`, `sigaction`
  (with `sa_restorer`) and `stack_t`, the `siginfo_t` and `sigset_t`, the
  signal numbers, and the auxiliary vector (no `AT_HWCAP`, `AT_PLATFORM`
  or `AT_SYSINFO_EHDR` is passed). A backend whose Linux differs in one of
  these moves that encoder into its directory. Argument order is already
  the table's (x86-64's `clone` passes `ctid` before `tls`).
- The thread pointer (`arch::tls`) is the kernel's: `Task.tls` holds it and
  a switch only installs it, never reads it back. That is sound on x86-64
  only because ring 3 cannot write `FS_BASE` (`CR4.FSGSBASE` stays off,
  `arch::cpu::init`), so every change goes through a syscall that updates
  `Task.tls`. A backend whose user code writes its thread pointer itself
  (aarch64's `TPIDR_EL0`, RISC-V's `tp`) must save it into `Task.tls` at
  switch-out; that path is a port item (A6 and later), and no code for it
  exists yet. The contract is written on `arch/x86_64/tls.rs`.
- The interpreter name (`ld-musl-x86_64.so.1`) appears only in comments
  and tests: the loader maps whatever `PT_INTERP` names.
- S9 takes an `Image`, not the plan's `bytes`: the loader streams a file
  in 128 KiB chunks and maps shareable segments from the page cache, which
  a byte slice would undo. `validate` returns the headers `load` needs, so
  the Linux loader, which looks at `PT_INTERP` and picks a bias in
  between, calls the two separately; `load` returns `Loaded` (entry,
  end, `AT_PHDR`) rather than a bare entry.

### The contract suite

`kernel/src/tests/arch_contract/` holds what every backend must pass, with
neutral calls only: nested `save`/`restore` and `without` from both mask
states and from the timer interrupt (the tick runs a probe through
`task::harness::note_tick_locks`), `wait` returning with interrupts on, a
soak of 1.1 million nested passes; the cycle counter never going back, its
calibration agreeing with the tick over five ticks, 100,000 monotonic reads;
`local()` being `area(id())`; and the hardware random source answering
always or never, with words that differ; the layout's windows in order and
page aligned, the page helpers at their edges (overflow included), the user
range's edges (`USER_TOP - 1`, `USER_TOP`, the last shared byte,
`USER_END`, the non-canonical hole, the kernel), the real validator
(`access_range`) refusing mapped kernel memory and ranges that cross
`USER_END`, a `phys_view` round trip and a soak of 100,000 frames written
and read through it with the allocator's live count unchanged. A6 added
the timer (holding the tick stops `task::ticks()`, disarming the deadline
timer does not, a soak of hold and release), the interrupt controller (a
mask reads back on every quiet line, lines past the controller ignore
writes, one message per vector, 100,000 mask writes) and PCI configuration
(each function's identity dword, reads and writes past the 4 KiB space,
the extended space, 100,000 reads); on the PC the table also runs the ECAM
comparison of `tests::x86::pci_ecam`; and power (the off plan is one line
and the same on 200 resolutions). Port I/O and the boot hand-off have no
contract case: the driver suites drive every `pio` call, and the boot itself,
the `boot_media` cases and the USB stick harness drive the hand-off. Run it with
`LAZYOS_TEST_FILTER=arch_ python tools/test/run.py --accel none`.

A3 added the address space's cases (`arch_contract/aspace*.rs`): the
handle's parts and generations on a reused root, `active_space` after
`switch_to`, map, query, protect and unmap of one leaf of every kind, fork
sharing a page copy-on-write, a fork that runs out of frames at each point
of the copy giving every frame back, and soaks of 5000 spaces built and
freed, 200 processes forked and reaped and a map soak, each checking that
frames, VMA lists and quota records return to their baseline. The user
pointer cases (`hardening_suite/pointer_validation.rs`) cover the copying
readers and `with_user_bytes`, including a refused range never running its
closure.

A4 added the trap cases (`arch_contract/trap.rs`, the round trip in
`arch_contract/round_trip.rs`, built for x86-64 only with its program): a first frame from
`new_context` read back through `TrapFrame` and `UserContext`, a handler
entry written through the frame and read back, a thread's first frame
(its creator's context, returning 0) and a kernel one, and a restarted
syscall. The round trip runs a real task: the backend's ring-3 program
(`tests/x86_64/trap_program.rs`, machine code, so not neutral) holds a known
value in every register across Linux syscalls, native syscalls and a spin
the tick preempts, while the kernel sends it `SIGUSR1` every tick; the
handler checks its three arguments and clobbers every register before
`rt_sigreturn`. Signals land both at a syscall's return and on a timer
frame. One task takes 12 entries, the soak six tasks 40 each. A kernel that
dropped `r12` when it rewrote a syscall's frame fails both cases.

The review added the ABI cases (`arch_contract/abi.rs`): a register set
and signal masks encoded into a signal frame and decoded back unchanged,
the FP image found through `fpstate_pointer` and read back equal, every
restartable syscall number under 1024 having a name, `image::validate`
accepting `psabi::ELF_MACHINE` and refusing the machine next to it, and a
soak of 2000 frames. The trap cases set the return value before entering
a handler and compare the creator's arguments 1 and 2 only, so a CPU whose
return register is the first argument passes them too.

A5 added golden tests of the x86-64 Linux ABI
(`tests/x86_64/abi_golden/`, x86-only by nature), written before anything
moved; since then only their setup changed (each case starts from the
signal suite's clean harness, and the refusals of `rt_sigreturn`'s reader
run with the user-pointer checks on), never an expected byte: on a stack filled with a sentinel byte, the
`rt_sigframe` for a fault, a sender and a timer `siginfo_t` compared byte
for byte, from the frame to the stack top (its `_fpstate` included, for a
fixed FP image), against an image built from Linux's header offsets
written as literals; `rt_sigreturn`'s reader on a frame written that way,
and its refusals; the 144 bytes of `struct stat` and the bytes after it;
`uname`, `/proc/version` and `/proc/cpuinfo`; the ELF machine check; the
`SA_RESTART` set over syscalls 0 to 1023; `arch_prctl`'s codes. The
numbering itself is checked textually: the arms of the new table are those
of the two old ones, whitespace aside, but for six lines: `dup` and `dup2`
got a handler each, `arch_prctl`'s arm names its new module, `futex`'s
number is the backend's `FUTEX` (202, which `futex.rs`'s `ENOSYS` note
names too), the fall-through calls the table's second half by its new
name, and `pause` and `getcpu` name `extra::`. `libs/lazyos-sys/tests/abi_convention.rs` holds the `cpu`
lines to the kernel's stub and to `raw.rs`.

## The backend directories

| Tree | Holds | Named by the rest of the kernel as |
|---|---|---|
| `kernel/src/arch/x86_64/` | The CPU: descriptor tables, exceptions and interrupt stubs, the local APIC and I/O APIC, the tick and deadline timers, TSC clock, per-CPU state, SMP bring-up, the Linux `syscall` gate, port I/O, the psABI (`psabi`) and `CPUID`'s identity | `crate::arch::<module>` |
| `kernel/src/process/linux/abi/x86_64/` | x86-64 Linux: the syscall table and names, `struct stat`, `epoll_event`, `O_DIRECTORY`, the signal frame and its FP image, `arch_prctl`, the machine name and `/proc/cpuinfo`; the CPU's ABI, not its instructions (the lint holds it to that) | `crate::process::linux::abi::<item>` |
| `kernel/src/platform/pc/` | The board: the seams `irq`, `pio`, `bus` (mechanism 1 and ECAM), `power` (with `acpi_sleep`), `handoff` (the bootloader) and `init`; behind them the 8259 (`pic`), the 8254 as boot evidence (`pit`), the CMOS clock (`rtc`), the lock-free 16550 writer (`raw_serial`), the ACPI tables (`acpi_tables`), the ACPI PM timer and HPET (`refclock`) | `crate::platform::<module>` |
| `kernel/src/arch/null/`, `kernel/src/platform/null/`, `process/{linux,native}/abi/null.rs` | Every seam with no CPU or board behind it (A9): `unimplemented!()` bodies, types of the shape neutral code needs, plausible constants. Built for every target but x86-64, so the neutral kernel type-checks there; a real backend starts from a copy | the same paths, on another target |

`kernel/src/arch/mod.rs` and `kernel/src/platform/mod.rs` are facades: each
builds one backend, chosen by `cfg(target_arch)`, and re-exports its modules.
Code outside a backend never writes the backend's own path
(`crate::arch::x86_64::..`, `crate::platform::pc::..`); the lint counts that
as a leak. A `pub(in ..)` visibility is the one place the real path must be
written, because visibility paths do not follow re-exports, and that is only
legal inside the backend anyway.

The split between `arch/` and `platform/` is by what would change: `arch/`
changes with the CPU, `platform/` with the board. It is not finished. Still
under `arch/x86_64/` although they are the PC's: the I/O APIC routing in
`irqchip` and `ioapic` (it reads the MADT), the channel-2 TSC calibration
in `time::calibrate` (its own 10 ms PIT window, not
`platform::pit::count_window`'s 50 ms one, so sharing it would change the
calibration), and port I/O itself (`io`, `string_io`). A6 put seams in
front of them (`platform::irq`, `platform::pio`) rather than moving them:
neutral code no longer names them, and moving the files is churn with no
change in what neutral code sees. The dependency also runs the other way:
`platform/pc/pic.rs` calls `arch::tick_source` and `arch::time`, because
masking line 0 masks the APIC timer when that is the tick, and `pit.rs`
uses `arch::timer_cal` and port I/O; that is backend calling backend, and
the timer seam names the tick's hold (`tick_held`) so neutral code never
says "line 0".

## The lint

```bash
python tools/arch/check_leaks.py --ratchet --summary   # CI; fails on any leak
python tools/arch/check_leaks.py -v                    # every file and line, with the rule
python tools/arch/check_targets.py                     # CI; the neutral kernel for aarch64 and wasm32
```

It scans the Rust of `kernel/`, `user/` and `libs/` outside any directory
named `x86_64` and outside `platform/pc/`, and the build's own files
(`tools/`, `build_support/`, `build.rs`). From A0 to A8 per-file counts
were ratcheted down against a baseline; A9 brought them to zero and deleted
it, so since A9 any hit fails. A line that looks like
a leak and is not one ends with `// arch-ok: <why>` (five do, listed under
"What A9 changed in behaviour"). The `page` rule is a heuristic: apart from
`!0xfff`, it counts a literal only on a line that names a page, an address, a
pointer or an offset, so that a driver's `1 << 12` flag or `0xfff` field mask
is not a hit.

A personality's ABI backend (`kernel/src/process/<personality>/abi/<cpu>/`)
holds a CPU's ABI, its register names and frame layouts, so the
`register`, `abiregs`, `page`, `backend` and `triple` rules leave it alone; since the
review the `crate`, `corearch` and `asm` rules apply there, because the ABI
is not the CPU's instructions: what the backend needs from the CPU comes
through the `arch` facade (`arch::cpu::identity()`, `arch::trap::
user_selectors()`). Those three rules found one hit there when they were
switched on (`machine.rs`'s `core::arch::x86_64` import for `CPUID`), which
the same change removed: they count 0.

The baseline by rule, at each stage (Review: after the fixes of the review
of A0 to A5):

| Rule | What it matches | A0 | A1 | A2 | A3 | A4 | A5 | Review |
|---|---|---|---|---|---|---|---|---|
| `register` | An x86 register as a field (`frame.rax`, `regs.rip`, `.cr3`) | 340 | 340 | 340 | 338 | 98 | 66 | 51 |
| `crate` | The `x86_64` crate | 286 | 118 | 69 | 30 | 17 | 17 | 17 |
| `page` | A literal page size in address arithmetic (`!0xfff`; `0xfff`, `<< 12`, `4096` or `0x1000` on a line about pages or addresses) | 282 | 282 | 204 | 202 | 199 | 197 | 196 |
| `corearch` | `core::arch::x86_64`, `core::arch::asm` | 115 | 74 | 74 | 74 | 40 | 21 | 19 |
| `triple` | A target or tool name (`x86_64-unknown-none`, `qemu-system-x86_64`); not the build machine's own triple | 91 | 91 | 91 | 91 | 91 | 91 | 91 |
| `backend` | A backend's own path (`arch::x86_64::..`, `platform::pc::..`); since A3 also the page-table backend's raw entries (`arch::aspace::entry`, `read`, and `leaf_slot_for_test` until A9 deleted it) | 0 | 0 | 0 | 11 | 11 | 11 | 7 |
| `asm` | `asm!`, `global_asm!` not already counted through `core::arch` | 8 | 8 | 8 | 8 | 6 | 6 | 6 |
| `facade` | A backend module reached through the facade (`arch::msr`, `platform::pit`, `use crate::arch::{lapic, ..}`); kernel only | not counted | not counted | not counted | not counted | not counted | not counted | not counted |
| | **Total** | **1122** in 364 files | **913** in 293 files | **786** in 246 files | **754** in 233 files | **462** in 206 files | **409** in 197 files | **387** in 195 files |

**The `facade` rule, added after the review, raises the total to 538 in
262 files.** The A0 to A5 totals above did not count this reach-through:
the facades re-export their backend whole (`pub use x86_64::*`,
`pub use pc::*`), so `crate::arch::lapic` compiles from anywhere, and the
`backend` rule only saw the backend's own path. The rule
(`tools/arch/facade.py`) counts each path `arch::<module>` or
`platform::<module>` and each item of a `use crate::arch::{..}` group that
names a module of the backend which is not a seam built so far: `irq`,
`time`, `cpu`, `layout`, `aspace`, `trap`, `exec`, `fpu`, `tls` and `psabi`
in `arch` (plan section 3.2, S1 to S8 and S14); none in `platform`, whose
seams are free functions (`window_poll`, `tick_poll`, `wall_clock`). A6
added `timer` and the platform's `irq`, `pio`, `bus`, `power` and
`handoff`, A7 `smp` (S13); the `syscall` gate is inside `trap` since A7,
so `linux` is no longer a module of the backend. It
counts an import once, not every call through it, and applies to
`kernel/` only (`user/` and `libs/` cannot name the kernel's `arch`). The
facade itself is unchanged.

| Tree | `facade` hits | Files |
|---|---|---|
| `kernel/src/tests/` | 88 | 44 |
| The rest of `kernel/src/` (drivers, `dev`, `input`, `sync`, `main.rs`, ...) | 31 | 19 |
| `kernel/src/task/` | 16 | 9 |
| `kernel/src/mem/` | 10 | 4 |
| `kernel/src/process/` | 6 | 4 |
| **Total** | **151** | **80** |

By backend module, with the stage that gives it a seam (counts include
the suite's):

| Module | Hits | Neutral users outside the suite | Stage |
|---|---|---|---|
| `irqchip`, `ioapic`, `pic` | 25, 1, 2 | `dev/{intx,irq,throttle}.rs`, `input/i8042.rs`, `task/irqwork.rs` | A6 (S10 interrupt controller) |
| `io`, `string_io` | 19, 1 | `block/ata.rs`, `block/virtio/io.rs`, `dev/{ops,pci}.rs`, `display/bochs.rs`, `input/{i8042,mouse,ps2}.rs` | A6 (S11 `platform::pio`) |
| `event_timer`, `timer`, `tick_timer`, `timer_cal`, `pit`, `refclock`, `cpufreq` | 11, 6, 3, 1, 3, 1, 1 | `task/{sched,idle,schedule}.rs`, `perf/imp.rs` | A6 (the timer seam) |
| `acpi_tables`, `rtc` | 5, 2 | `main.rs`, `process/power_acpi.rs` | A6 (S12 hand-off, `platform::power`) |
| `msr` | 5 | `mem/wc.rs` (PAT) | A6 (S11 `map_device` caching) |
| `lapic` | 10 | `dev/msi.rs`, `sync/entry/imp.rs` | A6 (MSI address), A7 (IPIs) |
| `smp`, `percpu`, `nmi`, `gdt` | 21, 3, 7, 3 | `main.rs`, `mem/{mod,tlb,uspace}.rs`, `fs/bootcfg.rs`, `sync/{ticket,entry/imp}.rs`, `task/{idle,kick,diag}.rs` | A7 (S13 CPUs, per-CPU state) |
| `linux` | 10 | `process/linux/{procctl,sig}.rs`, `task/signal/deliver.rs`, `task/{spawn,harness_frames}.rs` | A7 (`arch::trap::syscall`) |
| `pagewalk` | 4 | none | A7 (on the `aspace` walk) |
| `fault`, `fault_report`, `fault_storm`, `spurious_fault`, `probe` | 2, 1, 1, 1, 2 | none | the stage that moves their suites to `tests/x86_64/` (A6 for `spurious_fault_suite`), or A8 with the exception classes |

**After A6** the lint counts 429 leaks in 212 files, 60 of them `facade`
hits (from 538 and 151 at the review). The seams added are
`timer` in `arch` and `irq`, `pio`, `bus`, `power`, `handoff` in
`platform`. What is left, all outside A6:

| Module | Hits | Neutral users outside the suite | Stage |
|---|---|---|---|
| `smp`, `percpu`, `nmi`, `gdt`, `lapic` | 22, 3, 7, 3, 9 | `main.rs`, `mem/{mod,tlb,uspace}.rs`, `fs/bootcfg.rs`, `sync/{ticket,entry/imp}.rs`, `task/{idle,kick,diag}.rs` | A7 (S13 CPUs, IPIs, per-CPU state) |
| `linux` | 10 | `process/linux/{procctl,sig}.rs`, `task/signal/deliver.rs`, `task/{spawn,harness_frames}.rs` | A7 (`arch::trap::syscall`) |
| `pagewalk` | 4 | none | A7 (on the `aspace` walk) |
| `acpi_tables` | 1 | none (`smp_suite` reads the MADT's CPU count) | A7, with the SMP suites |
| `fault`, `fault_report`, `fault_storm`, `probe` | 1, 1, 1, 2 | none | WA1 or A8 (their suites: `fault_suite`, `mem_suite/fault_storm`, `smp_*`) |

**After A7** the lint counts 380 leaks in 191 files, 10 of them `facade`
hits, all in the suite (from 429, 212 and 60 after A6). By rule: `register`
51, `crate` 12, `page` 187, `corearch` 12, `triple` 91, `backend` 11, `asm`
6, `facade` 10. No neutral code outside the suite reaches a backend module
any more. What is left:

| Module | Hits | Where | Stage |
|---|---|---|---|
| `pagewalk` | 4 | `linux_compat_suite/execmem.rs` asks the CPU's whole walk whether an RX page refuses a store and an RW page a fetch, which `Leaf`'s rights (the leaf entry alone) do not answer | WA1, when the suite splits (an x86 check of a neutral case) |
| `gdt` | 1 | `fault_suite`'s ring classification builds a kernel frame from the GDT's selectors | WA1 or A8, with `fault` |
| `lapic` | 1 | `dev_suite/irq_real.rs` reads an MSI vector's pending bit in the local APIC; S10 (`platform::irq::requested`) has it for lines only | WA1, or an S10 `msi_requested` when a second backend needs it (A6's seam) |
| `fault`, `fault_report`, `fault_storm`, `probe` | 1, 1, 1, 1 | `fault_suite`, `mem_suite/fault_storm.rs`, `smp_space_suite` (the AP's store probe) | WA1 or A8, as above |

`smp_suite`'s read of the MADT's CPU count (`acpi_tables`) left the count
with the suite itself: `smp_suite` is `tests/x86_64/smp_suite.rs` since A7,
where the lint does not look, and it compares the MADT against the bring-up,
an x86 question. The neutral contract case (`arch_contract/smp.rs`) checks
`smp::count()` against the CPUs marked online.


And by where they are:

| Tree | A0 hits | A0 files | A1 hits | A1 files | A2 hits | A2 files | A3 hits | A3 files | A4 hits | A4 files | A5 hits | A5 files | Review hits | Review files | Removed by |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| `kernel/src/tests/` | 390 | 108 of 510 | 276 | 77 | 242 | 66 | 240 | 64 | 180 | 60 | 157 | 57 | 135 | 55 | Each stage, with the code it tests |
| `kernel/src/task/` | 220 | 33 | 204 | 23 | 196 | 23 | 196 | 23 | 54 | 3 | 33 | 1 | 33 | 1 | A8 (the native signal frame in `frames.rs`, with the native ABI's per-CPU part); A5 moved the Linux frame |
| `kernel/src/process/` | 128 | 19 | 124 | 19 | 106 | 11 | 100 | 7 | 13 | 5 | 4 | 1 | 4 | 1 | A6 moved `power.rs`'s triple-fault reset and port I/O to `platform::power`; A5 moved the Linux ABI (`procinfo`, `procctl`, `links`, `stat`); what is left is A7's `linux` |
| The rest of `kernel/src/` | 139 | 59 | 67 | 29 | 17 | 13 | 13 | 10 | 13 | 10 | 13 | 10 | 13 | 10 | A6 moved the drivers' port I/O and the PAT; DMA addresses (`block::virt_to_phys`) wait for a DMA interface no stage names yet |
| `tools/`, `build_support/` | 91 | 65 | 91 | 65 | 91 | 65 | 91 | 65 | 91 | 65 | 91 | 65 | 91 | 65 | A8 (the target table) |
| `libs/` (drivers, `lazyos-sys`) | 90 | 51 | 90 | 51 | 90 | 51 | 90 | 51 | 87 | 50 | 87 | 50 | 87 | 50 | device and DMA page sizes: a DMA interface no stage names yet (not A6); A8 (`lazyos-sys` raw calls) |
| `kernel/src/mem/` | 52 | 20 | 49 | 20 | 32 | 8 | 12 | 4 | 12 | 4 | 12 | 4 | 12 | 4 | A6 moved `wc.rs`'s PAT; `mmio.rs`'s physical width, `fbwindow.rs` and `EFER` at boot: no stage named yet |
| `user/src/` | 12 | 9 | 12 | 9 | 12 | 9 | 12 | 9 | 12 | 9 | 12 | 9 | 12 | 9 | A8 (`user::entry!`) |

The lint cannot see a page size spelled another way, a `u64` that is really
a virtual address, or a struct laid out for the x86-64 Linux ABI. The `null`
backend of A9 (the neutral kernel type-checked for another target) finds
what names an x86 item; what it found, and what neither sees, is under
"What A9 changed in behaviour".

## The test tree

Of the 108 suites under `kernel/src/tests/`, 56 have no leak in any file and
are neutral as they stand. The other 52 sort two ways. The sort below is
from each suite's own header and is provisional: a stage confirms it when it
moves the suite.

**x86-only**: they test the x86 mechanism itself, and move under
`kernel/src/tests/x86_64/` in the stage named:

| Suite | Tests | Stage |
|---|---|---|
| `arch_suite`, `gs_suite` | GDT and IST, `swapgs` | moved in A4 |
| `string_io_suite`, `spurious_fault_suite` | The `rep insw` fixup and the classifier for page faults a hypervisor fabricates | moved in A6 |
| `percpu_suite`, `smp_suite`, `smp_ipi_suite`, `preempt_lock_suite`'s NMI report cases (`x86_64/nmi_report.rs`, still run from `preempt_lock_suite`) | Per-CPU areas, AP bring-up, IPIs, the NMI report | moved in A7; `smp_entry_suite`, `smp_idle_suite`, `smp_tlb_suite` and `smp_space_suite` stay neutral (they run on `arch::smp` and `mem::tlb`; `smp_space_suite`'s store-probe case is x86-only since WA1a) |
| `timer_suite` (whole), `deadline_suite`'s `apic_tick.rs` and its `deadline_event_timer_boot` case, `dev_suite/irq_ioapic.rs`, the RTC register cases of `wallclock_suite` (`x86_64/rtc_decode.rs`), `boot_media_suite`'s cases (the loader's region kinds), `power_suite`'s ACPI plan cases (`x86_64/power_acpi.rs`), and the new ECAM comparison (`x86_64/pci_ecam.rs`) | PIT probe and window, APIC tick and TSC-deadline, I/O APIC routing, CMOS registers, `bootloader_api` maps, the FADT's S5 plan, mechanism 1 against ECAM | moved in A6; all but `timer_suite`, `string_io_suite` and `spurious_fault_suite` (listed in `suite.rs` under `cfg(target_arch)`) still run from their neutral suite's table, same names and order |
| `task_suite/{fpu_state,avx_state}` (moved in A4), `signal_suite/{fpstate,xstate}` (moved in A5, as `x86_64/signal_{fpstate,xstate}.rs`, still run from `signal_suite`'s table) | `FXSAVE` and `XSAVE` images | moved |
| `mem_suite/table_parents.rs` (as `x86_64/table_parents.rs`, still run from `mem_suite`'s table) and the file map's `parents` case | The R/W bits of the PML4, PDPT and PD entries above a leaf (issue #853) | moved in WA1a |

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
- The AHCI and NVMe drivers' bring-up clock is `time::tsc_ns` (since
  deleted by the review: `cycles_to_ns(cycles())`), falling back
  to `monotonic_ns`, the same arithmetic they spelled out.

## What A2 changed in behaviour

Nothing is meant to. Checked:

- `PhysAddr` is the kernel's own type with the `x86_64` crate's rules: `new`
  panics past 52 bits, `+` panics on overflow, `Debug` prints the same.
- `phys_view(addr, len)` is the old `phys_to_virt(addr)` as a pointer. It
  panics where that did, on a sum that overflows or leaves the kernel half;
  the length is checked only for overflow, in debug builds.
- The limits keep their values and their comparisons: the two `USER_MAX`
  and `LOWER_HALF_END` were `1 << 47` (`USER_END`), `USER_LIMIT` was
  `USER_TOP`, and `fs_base`'s inclusive `0x7fff_ffff_ffff` is `< USER_END`.
- `access_range` and `access_resident` now refuse a range that crosses
  `USER_END` before walking it. They refused it before too, a page later,
  at the walk of the first page past `USER_END`: the answer (`-EFAULT`) is
  the same, and a range of length zero is still accepted unchecked.
- `process::layout::heap_start` rounds with `page_up`, saturating at the
  last page as the old `saturating_add(0xfff) & !0xfff` did.

## What A3 changed in behaviour

Paging works as before: the same entries, flags and flushes. What differs:

- An `AddressSpace` carries a generation (1 to 4095 for a program's space,
  0 for the kernel's) in the bits below its root, so a space built on a
  recycled root frame is not equal to the dead one's handle. Keys a dead
  space left behind (a quota record, a device mapping) no longer name its
  successor. Logs print a space with its generation.
- `active_space()` returns the handle `switch_to` published on this CPU
  instead of rebuilding one from `CR3`; before a CPU's first publish it is
  the loaded table as a kernel space. Test builds assert the two agree.
- Mapping no longer goes through the `x86_64` crate's mapper. Parents are
  still created writable and user-accessible (issue #853), and new tables
  are zeroed frames from the same allocator; a mapping that cannot get a
  table frame fails as before.
- `for_each_leaf` (unmap, protect) flushes each leaf it
  changes on this CPU right after the write, as the per-page loops did; the
  shootdown of the span for other CPUs is recorded with `tlb::Batch::cover`
  and sent once after the walk, as before. The file write-protect changes
  leaves one at a time (`leaf`, `set`) and notes each in a `tlb::Batch`.
- Plan rule 3: the kernel no longer borrows user memory as a slice. Copies
  replace every reader but two, each bounded by the caller's own limit (a
  `CHUNK`, `CONTROL_MAX`, `MAX_DGRAM`) or made in 64 KiB pieces with a poll
  point between. The display present and the `AF_INET` pump, which never
  park, read and fill user pages in place through `with_user_bytes`. A
  terminal write (`write` to the terminal, native syscall 1) checks the
  whole range first, then copies it in 1 KiB pieces through a stack
  buffer, since the serial
  mirror can let other threads run; one that a sibling thread unmaps half
  way returns the bytes written so far instead of `-EFAULT`, and busybox's
  cursor-position request is answered even when it is split between two
  pieces.
- `sun_path` of an unreadable `sockaddr_un` reads as empty (`-EINVAL`), as
  the infallible accessor it replaces did.

A/B under WHPX on fresh OS volumes, six runs each side alternated, after
`query` and the entry decoder were made `#[inline]`: IRQ-to-task wake, input
to present, the IPC round trip and throughput, the present and idle context
switches all within run-to-run noise of A2. The `arch A3` row of
[`../perf/history.md`](../perf/history.md) is the final tree.

## What A4 changed in behaviour

The stubs are byte-identical (the timer and yield stubs call
`schedule_gate` instead of `schedule`; it takes the entry lock that
`schedule` took itself). What differs:

- A saved frame is read through its layout, not a word index the caller
  passes, so the three that existed (scheduler gates, error-code stubs, the
  native syscall's 7 words) cannot be confused. The word tables are those
  of the old code.
- Signal delivery inside a Linux syscall reads and writes the task's own
  kernel-stack frame through one `repr(C)` struct (`syscall_context`,
  `set_syscall_context`) instead of word offsets and a dozen
  `set_saved_register` calls; the words are the same and the per-CPU
  snapshot follows the rewrite as it did. A context restored by
  `rt_sigreturn` with another signal pending carries the restored
  `rcx`/`r11` into the next frame, as before.
- `set_syscall_context` sanitises the flags, the one sink the handler entry
  and `rt_sigreturn` share, as the old `set_user_return` did; a frame a gate
  saved (fault and sweep delivery) is written back with its flags as the
  CPU saved them, also as before. `tls::set` asserts a user address in
  debug builds; `task::set_tls` validates it first, as `fs_base` did.
- `HANG:LASTTICK` prints `user=0|1` where it printed `cs=`; no
  tool parses it.
- `Task.rsp` is `Task.frame`, `Task.fs_base` is `Task.tls`.

A/B under WHPX on fresh OS volumes against `main` (`02b5b0cdc`), three runs
each side alternated, medians: scheduler entry 3.6 µs p50 on both sides,
the in-kernel IPC round trip 0.5 µs and the cross-process one 8.7 µs on
both, idle context switches 42.6 and 42.1 per second, IRQ-to-task wake
97.8 and 94.0 µs p50; the p99s and Messenger throughput moved both ways
from run to run. The `arch A4` rows of
[`../perf/history.md`](../perf/history.md) are one more labelled run each.

## What A5 changed in behaviour

Nothing is meant to; the golden tests were written first to hold the
bytes. What differs in the code:

- The syscall arms are the old ones (checked textually, the six
  differences above being paths and names). `dup` and `dup2`
  have a handler each instead of one testing `nr == 32`, with the same
  answers (`EMFILE` only for `dup` of an open descriptor). The first table
  is `#[inline(always)]` into `linux_dispatch`, which it was part of; its
  second half is a separate function, as `extra::dispatch` was.
- The signal frame is written and read with the same unchecked writes and
  checked reads, in the same order, by the backend; the neutral side adds
  the `siginfo_t` after it, as before. `fp_state_below` compares with
  `MIN_FRAME_ADDR` (`PAGE_SIZE`) where it wrote `0x1000`.
  `sanitize_regs` writes the flags through `UserContext::set_flags`.
- `/proc/version` formats the machine from `abi::MACHINE`; the text is
  the same. `arch_prctl`'s `GET` codes still write 0.
- `process::load_planned` is no longer re-exported: loaders reach it
  through `image::load`. `Started.rsp` is `Started.sp`.
- `syscalls.abi` gained the `cpu` section; `abi_freeze.rs` skips it, and
  CI's base-branch step runs `abi_convention.rs` too.

## Review of A0 to A5

A review of the first six stages against the plan found places where a
seam was x86 in disguise or where two ways of doing one thing were left.
Fixed on the branch that followed it:

- The CPU's psABI is `arch::psabi` (ELF machine, red zone, stack alignment
  and call bias, `MINSIGSTKSZ`) with `fpu::{IMAGE_ALIGN, MIN_IMAGE}`, and
  the signal frame's placement reads them instead of x86 literals.
- The neutral signal tests no longer name the x86 frame's byte offsets
  (`abi::lf`, now re-exported to the suite only); the x86-only checks moved
  to `tests/x86_64/signal_frame.rs` with the same case names and order.
- A contract suite for the ABI backend (`arch_contract/abi.rs`).
- `enter_handler` and `FrameResult` carry the handler's return address; an
  unhandled restart returns what the rewound frame holds, and
  `restart_syscall` says what a CPU whose return register is arg0 must do.
- Fault and exception delivery take neutral values (`mem::aspace::Fault`;
  a signal, code and address); the x86 exception classes are the backend's.
- The entry lock takes the mode, not a selector; the suite's hooks follow.
- The tick count lives in `task`, `tsc_ns` is gone, the tick polls the
  machine through `platform::tick_poll()`.
- One name for each thing: the `sanitize_rflags` and `is_user_addr`
  aliases, the `signal::UserContext` re-export and three page literals are
  gone; `O_DIRECTORY` is the ABI backend's.
- The ABI backend asks the CPU through the seams (`identity()`,
  `user_selectors()`); the lint runs its instruction, `backend` and
  `facade` rules there, so a backend module or an instruction in it fails.
- The lint's `facade` rule counts reach-through the facade (below); its
  `usercopy` rule keeps S6's raw user accessors to `user_ptr`.
- User memory moves through `arch::aspace`'s accessors (S6's
  `copy_in`/`copy_out`); `user_ptr` keeps the checks.
- The trap contract holds on a CPU whose return register is arg0, and its
  ring-3 round trip is built for x86-64 only.
- The thread pointer's contract is written down (`arch/x86_64/tls.rs`).

Assigned to later stages (the plan's table says how):

- A6: a deadline and tick timer seam; `platform::power` for reset and
  power-off; the i8042 probe in `platform::init`.
- A7 (done, "What A7 changed in behaviour"): `AddressSpace` opaque in
  fact, with `flush(space, range, targets)`; the per-CPU state types out of
  the backend; `arch::linux` folded into a gate-neutral
  `arch::trap::syscall`; `pagewalk.rs` on the `aspace` walk.
- A8 (done, "What A8 changed in behaviour"): the native signal frame's
  register dump in a backend (`process/native/abi/x86_64/`); `UserContext`'s
  fields private to `arch`, the ABI backends reaching them through
  `UserRegisters`.
- WA0b (done, "What WA0b decided"): `UserAddr` in the copy seams; the
  seams left on a bare `u64` are listed there with the reason.
- WA1: the capability constants of rule 2; the S6 soak at the plan's
  scale; an opaque S9 `Headers`.
- A port (A6 and later): a backend whose user code writes its thread
  pointer saves it at switch-out.

Left as they are, on purpose:

- The suite builds only for x86-64 still: `mod x86` and the arch contract's
  ring-3 round trip are gated, but `fault_suite.rs`, `signal_suite/mod.rs`,
  `linux_compat_suite/execmem.rs`, `smp_sched_suite/{scaling,stress}.rs`
  and `task_suite/mod.rs` name `tests::x86` unconditionally. WA1 splits the
  suite, and gates or moves them then.
- `fpu::MIN_IMAGE` equals x86's `LEGACY_SIZE` by design: it is the neutral
  name of the smallest FP image a frame may point at, which another CPU
  sets to its own.

## What the review changed in behaviour

Nothing is meant to; the golden tests of A5 kept their expected bytes (one
import path changed). What differs in the code:

- `monotonic_ns` reads the tick count and its stamp under
  `arch::irq::without` instead of the `x86_64` crate's
  `without_interrupts`; both leave the mask alone when interrupts are
  already off and restore it only when they were on.
- The scheduler tick calls `platform::tick_poll()`, which is the two
  `ps2` calls it made, in the same order at the same point.
- The entry lock takes `TrapFrame::user_mode()` (or, in the `gsgate`
  macros, `fault::from_user` of the CPU frame's `CS`), the same `CS & 3`
  test the lock made itself, read where the selector was read.
- `/proc/cpuinfo` is built from `arch::cpu::identity()`: the same text,
  the quirks kept (base family and model without the extended fields,
  `x86_64 processor` when there is no brand string, `avx2` only beside an
  OS-enabled AVX). It now asks `CPUID` leaves 0 and 7 for AVX2 even when
  AVX is off, where it skipped them; the text does not change.
- The signal frame's `cs` and `ss` come from `arch::trap::user_selectors()`,
  the same GDT selectors.
- An unhandled restart returns what the rewound frame holds (`frame.ret()`),
  which on x86-64 is the number the old code returned.
- User memory moves through `arch::aspace`'s `load_user`, `store_user`,
  `copy_user_in`, `copy_user_out` and `borrow_user(_mut)`, after
  `user_ptr`'s unchanged checks: the same loads, stores and copies, but
  the piece-copy loop is now inlined into `try_copy_from` and
  `try_read_vec` where it was one outlined function (the perf A/B below).
- `time::calibrate` was left as it is: it times 11,932 PIT counts (about
  10 ms), `platform::pit::count_window` 50 ms, so calling that would change
  the calibration and the boot time.

## What A6 changed in behaviour

Nothing is meant to: every boot line the PC and q35 desktops print
(`HW:`, `timer:`, `irqchip:`, `BOOT:MEDIA`, the framebuffer and memory
lines) is the same as on `main` but for calibration numbers, and the
hot-path calls are `#[inline(always)]` delegates (no out-of-line
`platform::pc::{pio, bus}` or `arch::x86_64::timer` symbol in the kernel).
What differs in the code:

- **Timer.** `arch::timer` is what `task/*` calls: `program_deadline`,
  `deadline_available`, `end_of_tick`, `stale_tick`, `set_local_tick`,
  `tick_held` and `set_tick_held`. The old `arch/x86_64/timer.rs` (the tick
  source choice) is `tick_source.rs`, and its `tick_masked` and
  `set_tick_masked` are `apic_tick_masked` and `set_apic_tick_masked`: those
  touch only the local APIC timer's LVT mask, which `pic.rs` and
  `irqchip.rs` keep in step with line 0. The seam's `tick_held` is the
  other thing, what neutral code means by "the tick is held": on the PC
  line 0 at the interrupt controller, which holds whichever source ticks.
  The suites that masked line 0 by number use `tests/lines.rs` (`Quiet`,
  `with_tick`), which masks every line of the controller and holds or
  releases the tick through the seam.
- **Interrupt controller (S10).** `dev/irq.rs` asks `platform::irq` whether
  an interrupt is spurious or on a reserved line, `dev/msi.rs` composes the
  message through `msi_target` and `msi_message` (the same `0xFEE0_0000 |
  id << 12` and vector, written in the same order by `msi_hw::enable`).
  `spurious_lines()` is new, for the suite: `dev_irq_spurious_7_and_15`
  drives whatever lines it names (7 and 15 on the 8259, none on the I/O
  APIC, where its INFO line now says so in neutral words).
- **Power.** `process/power.rs` keeps the policy and the log lines and calls
  `platform::power::reset` and `power_off`, which do what it did (the 8042
  pulse, the settle, the triple fault; the S5 plan, its writes, the fixed
  ports, the halt). The i8042 probe left `arch::x86_64::init` for
  `platform::init`, and `HW:CPU:CLOCK` followed it as
  `arch::cpu::report_clock`, so the log keeps its order; `main.rs`'s
  `init_hardware` runs the three for the boot and for the test kernel
  (which called `arch::init` alone and would have lost the probe). A guest
  powered off by `shutdown` and reset by LazyShell's Restart ends its QEMU
  (`tools/shutdown/run.py`, and a QEMU without `-no-shutdown` exiting by
  itself).
- **Port I/O (S11).** The drivers' `in`/`out` are the same instructions
  through `platform::pio`. The device syscall's `pio` op keeps its range
  checks, unchanged and ahead of the access, and returns `-ENOSYS` first on
  a machine whose `pio::AVAILABLE` is false (a constant: on the PC the test
  folds away).
- **PCI configuration (S11).** `dev::pci::read32`/`write32` take a `u8`
  offset and call `platform::bus` with it, so every existing access is
  mechanism 1 exactly as before (the ECAM branch folds away; the kernel has
  no `bus::` symbol). The ECAM decision: mechanism 1 stays the path for the
  first 256 bytes, because it is what every boot has used on every machine
  LazyOS has met, and ECAM is reached only for the extended space
  (0x100..0x1000), which nothing in the kernel reads yet. That keeps the
  interface honest (an arm64 board implements both halves with ECAM)
  without changing a single existing access. Its windows come from the
  MCFG, which `libs/acpi` now parses (hostile-input checks, host tests on
  QEMU's q35 dumps and on bad tables, fuzz invariants); one bus's 1 MiB is
  mapped uncached through `mmio::map_kernel` the first time one of its
  functions is reached, so the boot maps nothing. A read past 0x1000 or
  without a window is all ones, a write there is dropped. On q35 the
  comparison test reads 9 functions' 576 dwords through both mechanisms.
- **Device memory (S11).** The PAT code (`IA32_PAT`, `wbinvd`, the 4 KiB
  leaf walk from `CR3`) moved verbatim from `mem/wc.rs` to
  `arch/x86_64/aspace/pat.rs`, in the same order with the same reasons;
  `mem/wc.rs` keeps `apply_policy`, the hypervisor test is
  `arch::cpu::under_hypervisor`, and APs install the WC entry through
  `aspace::pat::this_cpu`. `mmio::uncache_phys_map` calls
  `aspace::drop_stale_lines` (`wbinvd`) after its shootdown, as it did.
  `mmio::map_kernel` is the uncached device mapping the plan calls
  `map_device`; no second function was added beside it.
- **Boot hand-off (S12).** The bootloader's config and `entry_point!`
  moved to `platform/pc/handoff.rs`, which builds the `Handoff` before
  `kernel_main` runs (it only reads the loader's structure). The RSDP
  reaches `acpi_tables` through `handoff::adopt_firmware` at the point
  `main.rs` set it before. The UEFI/BIOS reading of the memory map is the
  hand-off's `detect_media`; `boot_media` keeps the verdict and its line.
  `gfx::FrameBufferInfo` and `PixelFormat` are the kernel's own copies of
  the loader's (the same fields); a pixel format a later loader adds is
  drawn as RGB, which is what the `_` arms always did with it. Only
  `platform/pc` names `bootloader_api` now. Checked with the USB stick
  boot under OVMF (`tools/boot/run.py`: UEFI, the ramdisk root, a 2048x2048
  BGR framebuffer).
- **Perf.** `perf` reads `PERF:clock` through `arch::cpu::clock_interval()`
  (a `ClockInterval`), the same numbers.
- **Suites.** Moved under `tests/x86_64/` (above, "The test tree"); the
  names and the order are unchanged.

What A6 leaves for later: the per-CPU state, IPIs and the local APIC's
other users, the Linux gate's frame, `pagewalk` and the SMP suites (A7,
done);
the DMA interface (`block::virt_to_phys`, `fbwindow.rs`'s leaf rewrite through the raw pointer `aspace::leaf_4k` hands it, and
the device page sizes in `libs/`), which no stage names yet; `mmio.rs`'s
physical-width `CPUID` and `mem::init`'s `EFER.NXE` write (the lint's
`corearch` and `crate` hits in `mem/`, no stage named); and the UART
tests (`dev_suite/irq_prompt.rs`, `preempt_wake_suite/irq_latency.rs`),
which still unmask the 8259's lines 0 and 2 by number around COM1.

## What A7 changed in behaviour

One change is meant: the `syscall` stub no longer writes the per-CPU
`EntrySnapshot` (15 stores, `gs:[off_uc + 0..112]`, at every Linux syscall),
and `clone` and `fork` read their creator's registers from its saved frame.
Everything else keeps its instructions: the IPI send, the shootdown (its
`SeqCst` fence before the online scan, this CPU's flush before the online
count is read), the `%gs` reads, the entry lock, the kick and idle wake and
the rest of the stub, checked against the A6 tip with `llvm-objdump`; the
seam functions are `#[inline(always)]` delegates, and the wake,
syscall-return and switch paths (`select_next`, `preempt_point`,
`syscall_return_point`, `may_run_here`, `oncpu::elsewhere`, `Batch`'s
methods, `aspace::{leaf, set, clear}`) are `#[inline]` so the moves did not
push them out of line. Boot order and log lines are unchanged. What
differs in the code:

- **CPUs (S13).** Neutral code asks `arch::smp`: `count()` where it read
  the online count, `start_all()` and `schedule_all()` from `main.rs`,
  `stop_others()` on a panic, `ipi(cpu, Ipi::Preempt)` for a kick (the same
  fixed IPI on vector `0x63`), `ipi(cpu, Ipi::Report)` from the entry
  lock's watchdog (the same NMI), `serve_pending()` in every interrupts-off
  wait. The x86 mechanism is `arch::mp`, which only the backend names
  (`arch::mp` against `arch::smp`: [smp.md](smp.md), "Bring-up"). The hang
  report's counter and `write_stack` moved to `task::diag`, `others_on` to
  `mem::tlb`.
- **Per-CPU state.** `Cpu` is `crate::percpu::Cpu`, laid out inside the
  backend's `Area` at the offsets it had; the `OFF_*` asserts moved with
  the asm that uses them.
- **Address space (S6).** The handle's encoding (`root | generation`) is
  the backend's; neutral code compares tables with `same_tables` (what
  `vma::register` did with `root()`) and prints `tables_id` (the same
  text). Every backend page-table call takes the handle. The flush is one
  backend call, `flush(space, span, targets)`: `mem::tlb` decides the
  targets (this CPU, and every other one once more than one is online),
  computed after this CPU's flush exactly as before. **x86-64's `flush`
  ignores `space`**: without PCID the TLB has one context, so `invlpg`
  drops the address from whatever table is loaded and the shootdown asks
  the other CPUs to do the same; a backend with ASIDs (arm64, PCID on x86)
  uses it. The backend says which with `aspace::FLUSH_NAMES_SPACE`
  (`false` on x86-64): `filemap::write_protect` starts a new `Batch` per
  space only where the flush names its space, so on x86-64 a write-back
  that write-protects a page in several spaces still sends one flush for
  all of them, as before A7; `linux_filemap_fork_write_protect` (two
  spaces sharing a file `MAP_SHARED`) covers it.
- **The `syscall` gate (S7).** `arch::linux` and `linux_frame.rs` are
  `arch::trap::syscall` (`trap/syscall/{entry,mod}.rs`): `context`,
  `set_context`, `user_sp`, `set_entry`, the suite's `set_parked_pc`, and
  `context_below(kstack_top, ret)`, the same read below a named task's
  stack top. `clone` and `fork` read the frame below their creator's own
  `kstack_top` (under the task table's lock), not through this CPU's
  syscall stack, which is the creator's only while it is in a syscall: a
  suite slot that spawns without one gets its own stack's top words, as it
  got the snapshot's, never another task's stack. The kernel task (no
  kernel stack of its own; only the suite forks from it, and it writes the
  child's frame itself) gives an empty context. To show the values are the
  same, a temporary comparison ran at the clone site and at signal
  delivery, with shared counters and printing only the first 8
  differences and then every power of two, through the ABI bench rows
  that clone, fork and take signals (thread, syncstress, procstress,
  threadsig, threadreap, forkwrite, fdinherit, sigstress, fpsig, alarm):
  no clone line showed a difference (threadsig's last clone line read
  `n=8 diff=0`). Delivery, which read the frame before A7 too, printed 19
  difference lines (17 in threadsig, so at least 4096 differences there,
  and 2 in alarm); the four read in full were a task blocked in its call
  with the copy overwritten by a sibling's syscall on the same CPU (the
  same `rip`, another thread's stack), and the rest are taken to be the
  same. The frame was right and the copy stale, which is why the copy is
  gone. `arch_trap_syscall_context_reads_the_stack_it_names` and its soak
  (`arch_contract/trap.rs`) read a parked pc back through `context_below`;
  the ring-3 round trip and the ABI bench cover `clone` end to end.
- **`pagewalk`.** `walk` reads `aspace::chain` of the loaded table and
  counts the entries up to the first absent one or leaf, as its own loop
  did; `writable` and `user_access_allowed` ask every entry of that walk,
  as before. `arch_pagewalk_stops_where_the_cpu_does` and its soak pin the
  stop rule and the leaf's frame.
- **Suites.** `percpu_suite`, `smp_suite` and `smp_ipi_suite` moved to
  `tests/x86_64/`, and `preempt_lock_suite`'s two NMI report cases to
  `tests/x86_64/nmi_report.rs`, still run from their tables (same names,
  same order). `arch_contract/smp.rs` (`count` against the online CPUs, a
  `run_on` soak) and `arch_contract/flush.rs` (the targets, this CPU's
  flush, the others' per span with their acks, a soak) are the contract
  cases of S13 and S6's flush.

Two inlining shifts seen in the disassembly, both harmless. In the SMP
kernel, `latency::window::poll_point`'s local copies inline
`task::current()` (one `%gs:0` load), which `irqoff::span_open` called
out of line at the A6 tip (a `call` and four register spills), as the
single-CPU kernel already did; each inlined `percpu::current()` brings the
debug build's alignment and null checks of its `&*`, whose cold edges call
`core::panicking::panic_misaligned_pointer_dereference` and
`panic_null_reference_constructed` through the GOT. How many local copies
of `poll_point` the kernel has moves with codegen (5 at the A6 tip, 6 after
step 2, 4 at the end of A7, with 23, 34 and 22 such calls in all); no run
takes those edges. In the single-CPU kernel `schedule_gate` inlines
`segs::save` and `segs::restore`, which it called (41 more instructions,
two fewer calls); the SMP kernel's is unchanged.

## What A8 changed in behaviour

A8 changes what the build and the package manager know, not what a
program runs: after the target table, the raw calls and `user::entry!`
every user program's `.text` was the same bytes as at the A7 tip (checked
per binary; the `.data` of 36 programs differs only in the line numbers of
panic locations, and `faultprobe`'s `_start` calls its three probes in the
`user` library); `pkgd` (and the LazyRAD IDE, through `pkgstore`) then
gained the `arch` check below, the only new code a program runs; the kernel was the same bytes until the native frame
moved (which writes the same words in the same order), and the
third-party recipes' x86-64 inputs are byte-identical (below). What
differs:

- **The target table.** `build_support/target.rs` holds one row per CPU:
  the kernel and native triples, the Linux-personality triple, zig's
  target, QEMU's binary, the C flags, OpenSSL's target, whether the row
  builds `portable` and whether the kernel has a backend for it.
  `tools/lazyos_target.py` mirrors it for the Python tools, and
  `tools/arch/test_target_table.py` (CI) fails when the two differ or when
  `Cargo.toml`'s artifact targets, `rust-toolchain.toml` or
  `.cargo/config.toml` stop naming the default row's triples. `LAZYOS_ARCH`
  picks a row (default `x86_64`); `aarch64` and `wasm32` exist and are
  refused (`the kernel has no <cpu> backend yet`) by the image build,
  `run_demo.py --arch` and the launcher's Advanced tab (these two before
  anything is built; a plain `cargo build` compiles the kernel and
  programs first, as artifact dependencies, and stops at the image step). About 60 tool files read their triple, zig target or emulator from
  the table instead of a literal (the `triple` rule went from 91 to 1).
- **`lazyos-sys`.** The raw call is `raw/x86_64.rs` (`int 0x80`, and the
  host-side Linux `uname` the detector uses); other targets get
  `raw/none.rs`, which returns `ENOSYS`. The frozen syscall table is
  unchanged.
- **`user::entry!`.** The 64 hand-written `#[no_mangle] extern "C" fn
  _start` of `user/` are `user::entry! { .. }`, which expands to the same
  function on x86-64 (the kernel enters it with `rsp` 16-aligned, 8 off
  the SysV convention, harmless without SSE; arguments come through
  syscalls). `faultprobe`'s `cli`/`div`/`ud2` probes and `msgbench`'s
  `rdtsc` are `user::arch`.
- **Packages name their CPU.** `[app] arch` (the table's names) is checked
  for spelling by both validators; `pkgd`, provisioning, Develop and the
  IDE's pre-check refuse a package for another CPU than the running
  kernel's with a problem naming both ("the package is built for aarch64
  and this system runs x86_64"), and boot reconciliation leaves an
  installed one unloaded; `init` neither lists nor starts it. Every manifest in the tree says `x86_64` and the
  image build stamps the selected row's name (core packages, samples,
  games). An absent `arch` reads as `x86_64`, for the LazyRAD packager
  (an outside crate) only.
- **Portable recipes.** On a `portable` row OpenSSL configures with
  `no-asm`, the WebKit port turns its JIT off for JavaScriptCore's C loop
  (`jsc-jit` is refused), and simdutf builds its fallback only. On x86-64
  every library config, bundle cache key, configure command and the
  port's options dump byte-identical before and after
  (`tools/webkit/test_portable.py` pins the strings), so no bundle is
  rebuilt.
- **The native signal frame** is the native personality's ABI backend,
  `process/native/abi/x86_64/` (`encode`, `decode`, `FRAME_SIZE`), in the
  shape A5 gave the Linux frame; `task::signal::frames` places it.
  `UserContext`'s fields are `pub(in crate::arch)`; an ABI backend takes
  the registers by name through `UserRegisters`
  (`UserContext::abi_registers`, `from_abi_registers`), which the lint's
  `abiregs` rule keeps out of every other file. The suites use the
  accessors; the RFLAGS bit checks of `rt_sigreturn` moved to
  `tests/x86_64/signal_flags.rs` (`task_signal_sigreturn_flags_are_sanitised`,
  `task_signal_sanitize_flags_soak`), the native frame's bytes are pinned
  by `x86_abi_golden_native_frame{,_parse}`, and the contract suite has
  `arch_abi_native_frame_round_trips` and `arch_abi_native_soak`.

**After A8** the lint counts 231 leaks in 116 files (from 380 in 191 after
A7). By rule: `register` 0 (51), `triple` 1 (91), `corearch` 7 (12), `asm`
3 (6), `crate` 12, `page` 187, `backend` 11, `facade` 10, `abiregs` 0
(new). By tree: `kernel/src/tests/` 122 in 48 files, `libs/` 84 in 48,
the rest of `kernel/src/` 17 in 12, `user/src/` 7 in 7, `tools/` 1 in 1;
`kernel/src/task/` and `kernel/src/process/` hold none. What is left outside the suite, and whose it is:

| Where | Hits | What | Owner |
|---|---|---|---|
| `libs/`: drivers (`ahci` 20, `rtw88` 12, `intelgfx` 9, `nvme` 9, the NICs, `virtio`, `hda`, `xhci`) and `crypto`, `messenger`, `membook`, `lazyos-sys`'s `sysinfo`, ... | 84 | device and DMA page sizes, page-sized buffers, the size `sysinfo` reports pages in | a DMA interface no stage names yet; A9's `null` backend for the rest |
| `user/src/` | 7 | DMA granules of `netdrv`, `sndd`, `usbd`, `wifid`; `heap.rs`'s `MAX_ALIGN` | the same DMA interface; WA2 for the heap |
| `kernel/src/` outside the suite: `block/` (DMA), `dev/selfcheck.rs`, `arch/mod.rs`, `mem/{mmio,fbwindow,mod}.rs` | 17 | DMA addresses (`block::virt_to_phys`), `mmio.rs`'s physical width, `fbwindow.rs` | as after A7: no stage named yet |
| `tools/linuxapps/dashgen.py` | 1 | dash's hand-written x86-64 `config.h` | WA2 (Linux programs for another CPU) |

Not counted by the lint, and still x86-64 only: the artifact targets in
`Cargo.toml`, `rust-toolchain.toml` and `.cargo/config.toml` (held to the
table by `test_target_table.py`; Cargo cannot take them from an
environment variable, so a second backend adds its own), BusyBox's Docker
platform and ELF machine check (`tools/abi/busybox.py`), the musl loader
name of `tools/selfhost`, the netboot kernel name, `user::entry!` and
`user::arch` (defined for x86-64 only) and `lazyos-sys`'s `raw/none.rs`: A9 (the `null` backend
type-checks the neutral kernel) and WA2 (native userspace for the target).

## What A9 changed in behaviour

A9 is the proof of step 1: the neutral kernel built against a backend
with nothing in it. x86-64 behaviour is unchanged but for one assertion:
the default kernel, built deterministically (no incremental build, one
codegen unit) at the A8 tip and after the null backend, differs in 15 of
2594 functions, all on the paths moved behind seams below; the lint commit
after it changes alignment padding only (10 functions, `int3` runs).

- **The `null` backend.** `kernel/src/arch/null/` and
  `kernel/src/platform/null/` implement every seam the facades export (S1
  to S14, `arch::timer`, `platform::power`, the platform's free functions)
  with `unimplemented!()` bodies (`loop {}` where a function never
  returns); `arch/null/gates.rs` names, `#[no_mangle]`, the neutral entry
  points a backend's gates call (syscall, scheduler, tick, lines,
  messages, faults, the hang report, CPU start and stop), so the kernel
  behind them is reachable on a target check. The two personalities have a
  `null` ABI backend beside `abi/x86_64/`. The facades pick `x86_64`/`pc`
  on `target_arch = "x86_64"` and `null` on any other target;
  `tools/arch/test_check_leaks.py` holds the null backends to exactly the
  seams (no extra module a neutral caller could lean on).
- **x86 crates for x86 only.** `bootloader_api`, `uart_16550` and
  `x86_64` are dependencies of the x86-64 target only, so a neutral file
  that names one fails to build elsewhere. What that found moved behind
  seams: block DMA's address walk (`arch::aspace::kernel_phys`), `EFER.NXE`
  at boot (`arch::aspace::init_paging`), MAXPHYADDR
  (`arch::cpu::phys_limit`), `mem::fbwindow`'s leaf rewrite
  (`arch::aspace::set_kernel_leaf`), `dev::selfcheck`'s IDT read
  (`arch::trap::vector_present`, `LINE_VECTOR_BASE`), the console UART
  (`platform::console_uart`, `platform::ConsoleUart`), and `dev::irq`'s
  table is sized by `LINES`. The behaviour difference:
  `physical_offset()` is a `u64` and no longer re-asserts on every call
  that the loader's offset is canonical (a compare and a panic path fewer
  in `mmio`, `acpi_sleep` and `lapic::init`; `kernel_phys` keeps
  `VirtAddr::new`'s assertion). `mem::init` checks the offset once instead,
  and more strictly: it must lie in the kernel half (`KERNEL_BASE` and
  up, which on x86-64 is canonical), as `phys_view` already required of every address it
  hands out.
- **The target check.** `python tools/arch/check_targets.py` (CI job
  `arch-targets`) runs `cargo check -Zbuild-std=core,alloc` of the kernel
  (default and `LAZYOS_SMP=1`) and of `lazyos-sys` for
  `aarch64-unknown-none` and `wasm32-unknown-unknown`, in
  `target/archcheck` with the shell's `LAZYOS_*` switches cleared. It
  fails on an error and on a kernel warning other than dead code (an
  unused import there is a `cfg` gap); the dead code (about 1100 warnings
  a target) is the Linux handlers, which only an ABI backend's syscall
  table names. Beyond what the null backend's commit moved the compiler
  found nothing; wasm32's 32-bit `usize` passes.
- **The lint at zero.** From 216 leaks in 107 files to none, and
  `tools/arch/leak_baseline.json` is deleted: `--ratchet` fails on any
  hit. Libraries and programs read the CPU's page from
  `lazyos_sys::page::{PAGE_SIZE, PAGE_SHIFT}` (`page/x86_64.rs`,
  `page/none.rs`): `membook`'s frame and slab size, `ahci`'s PRD split, the
  NIC and Wi-Fi rings, the user drivers' DMA regions, the user heap's
  alignment cap, `sysinfo`'s frame bytes. Device units stay device
  constants (`IDENTIFY_BYTES`, `GTT_UNIT`, `LAPIC_BLOCK`,
  `QUEUE_PFN_SHIFT`, ...); values that were never pages got names that say
  what they are. `lazyos-crypto`'s TSC and RDRAND are `rng/x86_64.rs`
  (`rng/none.rs` has no source). The suite cases that test x86-64 itself
  moved to `tests/x86_64/` (`fault_suite`, the direction flag, the fault
  storm, the PML4 kernel half, the hypervisor signature, the raw PTE
  helpers `tests::x86::pte`), still run in the same order behind a per-case
  `cfg`; the stale-TLB controls change a leaf through `arch::aspace::{leaf,
  set}`, so `mem::leaf_pte_for_test` and `aspace::leaf_slot_for_test` are
  gone; the MSI pending check is `platform::irq::msi_requested`.

The lines marked `arch-ok`, each a value the lint's heuristic reads as a
CPU page and is not:

| Where | Why |
|---|---|
| `kernel/src/block/dma.rs`, `Page`'s `repr(align(4096))` | `align` takes a literal; a `const` assertion holds it equal to `mem::PAGE_SIZE` |
| `kernel/src/block/virtio/queue.rs`, `repr(align(4096))` | The virtio legacy queue's alignment (virtio 1.0, 2.4.2), a device unit |
| `kernel/src/tests/dev_suite/irq_real.rs`, `repr(align(4096))` | The same legacy queue, in the suite's own device |
| `libs/nvme/src/lib.rs`, `PAGE` | NVMe's memory page (`CC.MPS = 0`), a device unit |
| `tools/linuxapps/dashgen.py`, dash's `config.h` | One CPU's answers (x86-64 Linux) until WA2 builds Linux programs per CPU |

What neither the lint nor the target check sees, and whose it is:

| What | Where | Owner |
|---|---|---|
| ~~The suite on another target~~: done in WA1a ("What WA1a changed"); `check_targets.py` checks the suite's build too | `kernel/src/tests/` | WA1a |
| A page size spelled another way: the PML4 index math (`<< 39`) in `mem/accounting.rs` and `mem/uspace.rs`, the usbd xHCI `PAGESIZE` read that assumes a 4 KiB `PAGE` | `kernel/src/mem/`, `user/src/bin/usbd/` | WA1 (a backend with other page tables finds them) |
| Kernel windows walked as x86 tables: `mem::fbwindow::window()`, `mem::mmio::kernel_window()` | `kernel/src/mem/` | WA1 |
| PC devices in the neutral tree: `serial`'s COM1 port, `dev::msi::VECTOR_BASE`, `input/{i8042,ps2}` | `kernel/src/` | the second machine's backend (WA1 for wasm32 has none of them) |
| Code only a syscall table reaches: the Linux handlers type-check but are dead on a null target | `kernel/src/process/linux/` | WA2 (an ABI backend for the target) |
| User programs: `user::entry!` and `user::arch` exist for x86-64 only, so `user`'s binaries do not build elsewhere (its library does) | `user/` | WA2 |

## What WA0b decided

WA0b is the plan's width stage (section 5.3, item 2): measure what a
32-bit kernel costs, choose, and give the seams the user address type. x86-64
behaviour and code are unchanged: the default kernel built
deterministically (no incremental build, one codegen unit) before and after
has the same 2632 functions at the same addresses and sizes, and the same
disassembly once rip-relative displacements are masked; only those
displacements differ, into `.data.rel.ro`, whose panic locations moved with
the edited lines.

**The measurement**, at the A9 tip. Every command clears the shell's
`LAZYOS_*` switches, sets `CARGO_BUILD_JOBS=6`, and shares `--target-dir
target/archcheck` with `check_targets.py`:

| Target `T` | Width | Errors without the suite (`cargo check -p kernel --target T -Zbuild-std=core,alloc`) | With it (`LAZYOS_TESTS=1`, same command) |
|---|---|---|---|
| `T = wasm32-unknown-unknown` | 32-bit | 0 | 227 |
| `T = aarch64-unknown-none` | 64-bit | 0 | 227 |
| `T = wasm64-unknown-unknown` (tier 3; the pinned nightly builds its `core`) | 64-bit | 0 | 227 |

The three sets of 227 are the same errors at the same places: 220
unresolved names (`E0425`), 4 missing methods (`E0599`), 3 missing paths
(`E0433`). By tree: `tests/mem_suite` 83, `tests/ext2_suite` 50,
`tests/linux_compat_suite` 40, `tests/dev_suite` 20, `tests/loader_suite`
9, `tests/ipc_shared_suite` 7, `tests/arch_contract` 5,
`tests/smp_tlb_suite.rs` 5, `tests/smp_space_suite.rs` 2, one each in
`tests/{display_suite, firmware_suite, smp_sched_suite,
fault_resident_suite.rs, signal_suite}`, and `mem/mod.rs` (the test hook
`backend::is_loaded`). All are names the null backend does not have (the
x86 PTE helpers, `tests::x86`, `UserContext::pattern`,
`FpState::{set_word, same_state}`); none is about width. Name errors
stop rustc short of checking every body, so 227 is a floor for the suite,
but the difference between the 32-bit and the 64-bit targets is zero.

A clean compile says nothing about truncation, which is silent, so clippy
counted it:

```
cargo clippy -p kernel --target wasm32-unknown-unknown -Zbuild-std=core,alloc \
    --target-dir target/archcheck --message-format json -- \
    -W clippy::cast_possible_truncation -W clippy::cast_possible_wrap
```

It exits 101, but the count is complete: the only errors are 7
deny-level lints in `kernel/src/dev/` (`absurd_extreme_comparisons` and
`reversed_empty_ranges`), because the null platform's `irq::LINES` is 0,
and every warning is still emitted. In the neutral kernel (not
`arch/x86_64`, `platform/pc` or the null backends) it reports 690 casts (`check_targets.py --casts`
asks only for `cast_possible_truncation`, so it reproduces the 323 below,
not the 690),
of which **323 cast a 64-bit integer to `usize`** (319 `u64`, 4 `i64`);
the rest narrow between fixed widths and mean the same on every target.
The same run reports 50 more in the libraries the kernel links: 21 in
`lazyos-sys`, 20 in `ext2fs`, 4 in `gpt`, 2 each in `fused` and `nvme`,
1 in `ahci`. The lint fires on the cast whatever the target and cannot
see a guard before it, so the 323 were sorted by what the value is (a
pattern sort, then the sample below read by hand):

| What is cast | About | Verdict |
|---|---|---|
| A constant (`PAGE_SIZE as usize`, `SIZE as usize`) | 60 | harmless |
| A descriptor, process or thread id, signal or handle | 135 | harmless for descriptors, ids and signals, which Linux takes as `int`; a Messenger handle (`ipc/handles.rs:126,164,174`) is cast before the table lookup, so 4 GiB plus `n` names slot `n`: wrong but safe |
| A CPU or task slot kept in a `u64` atomic | 6 | harmless |
| A caller's length or buffer capacity | 55 | about half guarded; the rest wrong but safe on 32 bits |
| A file or disk offset, a size, a difference of the two | 40 | mostly guarded; about ten real |
| Other (display geometry, limits, ring indices) | 30 | harmless or guarded |

What the lint does not see:

- **A 64-bit quantity kept in a `usize`.** Searched: struct fields
  declared at the start of a line and named offset, position, size,
  length, address or similar, in the neutral kernel only (not its
  libraries, not parameters or return types). That finds the descriptor
  snapshot (`task/snapshot.rs`): its read/write position is a `usize`,
  which `fd_seek` fills with `new as usize` from an `i64`, and its
  functions (`fd_peek_at`, `fd_offset`, `prepare_fd_write`,
  `fd_apply_write`, `fd_apply_pwrite`, `fd_set_len`) take and return file
  offsets as `usize`. File offsets in the VFS, ext2, the page cache and
  `memfd` are `u64`. Parameters, returns and the libraries are unsearched.
- **An integer cast to a pointer.** 70 lines of the neutral kernel cast
  to a raw pointer; at least 15 of them turn an address held in a `u64`
  into one (MMIO register windows, DMA bounce pages, the memory disk), which
  truncates silently on wasm32. Nearly all are driver code a wasm32 kernel
  does not build; they were not sorted further.

The sample, read by hand. Harmless, because a check before the cast bounds
the value: `block/mem.rs:52,60` (`check_range`), `process/elfhdr.rs:153`
(`INTERP_MAX`), `fs/ramfs/nodeio.rs:44,67` (the offset is below the data's
length, or `usize::try_from` checked the end), `ipc/syscalls.rs:203`
(`MAX_PARCEL_BYTES`), `process/linux/scm.rs:61` (`CONTROL_MAX`),
`process/linux/select.rs:171` (`FD_SETSIZE`), `process/linux/io.rs:254`
(the pipe capacity), `fs/fat/chain.rs:144` and `ext2fs`'s
`read_run.rs:37` (the `min` comes before the cast), `klog.rs:41,63` and
`ext2fs`'s `io.rs` (a remainder modulo a small number). Real 32-bit bugs,
for WA1, none a memory-safety bug:

| Where | What goes wrong on 32 bits |
|---|---|
| `fs/ext2/fsimpl.rs:174`, `fs/vfs/filesystem.rs:120`, `fs/openfile/mapping.rs:321`, `mem/memfd.rs:221`, `libs/ext2fs/src/indirect.rs:239` | `n.min((size - offset) as usize)`: a file with 4 GiB or more past the offset reads or writes a wrongly short length, or none |
| `process/linux/filerw.rs:95,103,104,153`, `process/linux/mmapvfs.rs:175`, `task/snapshot.rs:246` | A file offset or a seek position past 4 GiB lands in the descriptor snapshot at the offset modulo 4 GiB |
| `process/linux/links.rs:52`, `process/mod.rs:259`, `process/inetsys.rs:111,129`, `process/linux/filerw.rs:28,132,153`, `process/linux/epoll.rs:153` | A caller's length cast before a `min`: 4 GiB plus `n` counts as `n` (a short result) |
| `ipc/syscalls.rs:174,233,303,376,400`, `ipc/syscalls/regops.rs:218`, `ipc/syscalls/waitop.rs:81` | `buf_cap as usize` before a compare: a huge capacity can count as a tiny one (a wrong `E2BIG`, or a short slice) |
| `ipc/handles.rs:126,164,174` | A Messenger handle cast before the table lookup: 4 GiB plus `n` names slot `n` |

The fix is the same everywhere and free on x86-64: `usize::try_from`, with
`unwrap_or(usize::MAX)` where a `min` follows and an error where the value
must fit.

**The decision**: a 32-bit kernel, and why, is in the plan (section 5.3,
item 2). In short, the compiler finds nothing; the hand-read sample found
28 distinct real places in 16 files (the table above; `filerw.rs:153` is
in two rows), and the buckets that hold
them, about 100 casts, bound what a full reading could add; a 32-bit
kernel keeps one memory type and Safari. `UserAddr`, `PhysAddr` and file offsets stay `u64`; the 32-bit
work enters neutral code only as checked conversions.

**`UserAddr` in the seams.** The copy seams took the user address as a
bare `u64`:

- **Changed**: `arch::aspace::{load_user, store_user, copy_user_in,
  copy_user_out, borrow_user, borrow_user_mut}` take a `mem::UserAddr`, in
  the x86-64 backend (`aspace/user.rs`, where it becomes a pointer) and the
  null one. `user_ptr` is their only caller; its checks hand back the
  address they proved (`validate`, `validate_resident`, inlined around the
  unchanged `check`) through `UserAddr::validated`, a `pub(crate)`
  constructor without a compare: the page walk behind it already refused
  everything at or past `USER_END`. Its documentation names the two cases
  that pass any address: an empty range, whose address reaches no seam,
  and the suite's trusted-pointer mode, which hands kernel buffers to the
  seams on purpose. Piece starts step with `UserAddr`'s `+` and
  `wrapping_add`, the arithmetic they had. New contract case
  `arch_layout_user_addr_steps`. `user_ptr`'s public functions still take
  the raw `u64` of a syscall argument.
- **Left, a register value rather than a checked address**: `UserContext`
  and `TrapFrame`'s `pc` and `sp`, `UserContext::enter_handler`'s `pc`,
  `sp` and `ret`, `arch::exec::new_context`'s entry and stack,
  `new_thread_context`'s stack, `load_user_state`'s `tls`,
  `outer_user_pc`, `arch::trap::syscall::{user_sp, set_entry,
  set_parked_pc}`, `arch::tls`, and the fault address an exception
  reports (`signal::deliver_exception`'s `addr`). They hold whatever the
  program, the loader or the CPU put there (a stack pointer may equal
  `USER_END`, a forged frame anything), and `harden` decides whether to
  resume with them.
- **Left, a raw syscall argument with no check above the seam**: the Linux
  ABI backend's `fill_stat`, `read_epoll_event` and `write_epoll_events`.
  They reach memory only through `user_ptr`, which checks every access; a
  `UserAddr` here would need a new check on the path or an unchecked
  constructor in every handler. WA1 types them with `user_ptr`'s own API
  (about 250 calls in 60 files outside the suite).
- **Left, a frame whose bound is not a `UserAddr` check**: the Linux
  backend's `encode` (its `frame` and `fp_addr` come from `frame_base` and
  `fp_state_below`, which bound them below a stack top no higher than
  `USER_END`, not by a range check) and `fpstate_pointer` (its frame is not
  checked first, and it returns a pointer read from user memory, possibly
  0); the native backend's `encode` and `decode` likewise. Typing them
  needs a new compare on the delivery path.
- **Left, checked above but not free to type**: the Linux backend's
  `decode` and `read_fpstate`. `harden::parse_frame` and
  `restore_fpstate` run `is_user_range` on the address just before the
  call, so a `UserAddr` fits; but both forms tried (`UserAddr::range` in
  place of `is_user_range`, and `UserAddr::new` after it) change
  `sys_rt_sigreturn`'s code (32 and 64 bytes shorter), which this stage's
  identical-code rule does not allow. WA1 types them when it touches
  `harden`.
- **Left, ambiguous**: the page-table seams `arch::aspace::{map, query,
  leaf, set, clear, for_each_leaf, count_leaves, reclaim_empty, walk_all,
  next_populated, chain, missing_tables}` name any address of a space,
  including the shared window and the device windows a driver is given,
  and their callers carry the address from a VMA or a fault, not from a
  `UserAddr`. A backend with two roots (aarch64) is the one that needs the
  distinction, so the type comes with it or with the VMA layer.

**What WA1 did with this**: see "What WA1a changed" and "What WA1b
changed" below. `python tools/arch/check_targets.py --casts` prints the
casts left (294) as information, not a failure, and CI does not run it.

## What WA1a changed

WA1a is the first half of stage WA1 (sub-steps 1 to 4 of the brief): what
the neutral kernel and its suite needed before a WebAssembly backend can
run them. The backend itself (`arch/wasm/`, `platform/web/`), the Node
harness, the S6 soak's scale and the front ends are WA1b.

- **The 28 width bugs WA0b listed are fixed**, with conversions that cost
  nothing on x86-64: a file-size difference or a caller's length before a
  `min` saturates (`usize::try_from(..).unwrap_or(usize::MAX)`), a
  Messenger buffer capacity goes through `MsgArgs::cap` (saturated), a
  handle that does not fit a `usize` names no slot (`Table::slot`), and
  the descriptor snapshot (`task/snapshot.rs`) keeps its position and takes
  its offsets as `u64`, converting to an index only where it touches its
  in-memory data. `check_targets.py --casts` on wasm32: 323 before, 294
  after. The default kernel built deterministically (no incremental build,
  one codegen unit) has the same 3207 symbols, sizes and masked
  disassembly before and after.
- **The suite's own user memory.** `tests::UserBuf` maps scratch user
  pages below 4 GiB in the space the CPU runs and reaches them only through
  `user_ptr`'s copies. The trusted-pointer mode (validation off, kernel
  buffers passed as user pointers) stays on by default: 547 of the 1978
  cases rely on it, too many for this stage. The harness counts them
  instead: `user_ptr::take_trusted_uses` counts the accesses the mode let
  through at a kernel address, and a case with any prints
  `TEST:<name>:INFO:trusted=<n>`. The contract suites are at zero (their
  one such case, `arch_layout_user_addr_steps`, uses a `UserBuf`). The
  count is an x86-64 measure: it sees a kernel address by its place above
  `USER_END`, and on wasm32 a kernel pointer is a small linear-memory
  offset, below it. Turning the mode off there therefore refuses nothing
  by itself; WA1b converts or marks the counted cases before the
  WebAssembly backend runs them.
  The largest users are the Linux suites (`linux_*` 185 cases,
  `linux_compat_*` 110), `dev_*` 52, `input_*` and `display_*` 25 each.
- **The suite type-checks on every target.** The 227 errors of WA0b are
  gone and the count was the whole of it: the neutral cases read a mapping
  through `tests::leaves` (`leaf_at`, `frame_of`, over `arch::aspace::leaf`)
  and test the `Leaf`'s `prot`, `kind`, `frame` and `cache` where they
  tested x86 entry bits. The decode is not one to one (a lone PCD reads
  as uncached, SHARED outranks COW), but it is for every entry
  `entry::encode` writes, the only writer, so they check what they did. What is x86's own moved or is gated per case and still runs in
  the same order: the table hierarchy above a leaf (issue #853,
  `tests::x86::table_parents` and the file map's `parents` case), the
  stale-TLB control's store probe, the x86 walk in `execmem_wx_cycle`, and
  `execmem_sigsegv_siginfo_code`'s exception frame. The null backend has
  the contract suite's hooks under `cfg(lazyos_tests)`
  (`smp::{run_on, start_aps_for_test, flushes_served}`,
  `aspace::{is_loaded, is_write_combining}`, `fpu::state_size`,
  `FpState::{set_word, same_state}`, `UserContext::pattern`).
  `check_targets.py` checks a third kernel build, `tests`
  (`LAZYOS_TESTS=1`), on both targets, failing on errors only: the suite
  is linted on no target, and its x86-64 build has unused imports of its
  own. The `execmem` cases still call x86 machine code (`B8 imm32 C3`);
  they compile everywhere and need per-CPU bytes to run elsewhere.
- **Capabilities as constants.** `arch::aspace::ALIASED_MAPPINGS`
  (`mem::ALIASED_MAPPINGS`) and `arch::exec::HOST_THREADS`, `true` and
  `false` on x86-64 and in the null backend (a port with page tables and
  a CPU). Neutral code tests them where 5.2 of the plan says it must:
  `fork` refuses without aliased mappings (copy-on-write is two mappings of
  a frame), `ipc::shared::map` refuses a second task's mapping (the copy
  per mapper of decision 1 is WA2's), and a preemption point returns at
  once where each task has a host thread. `yield_now`'s `switch` keeps its
  contract: on such a backend it parks the calling thread until the task
  is picked again. The constants fold, so x86-64 code is unchanged.
- **S9's `Headers` is opaque.** Its fields are private to the ELF code;
  the rest of the kernel asks `entry()`, `is_position_independent()` and
  `has_interpreter()`, and the ELF loader alone reads `phdrs()`. This is
  the one neutral change with a code difference: the default kernel's
  `linux::elf::load_image::<VfsFile>` is 2 bytes longer (registers and two
  stack slots allocated in another order); every other function has the
  same name and size (the disassembly was compared whole only for the
  width fixes, where it was identical).

WA1b did the backend and its harness; see the next section.

## What WA1b changed

WA1b is the second half of stage WA1: the WebAssembly backend and the
suite running on it in Node.

- **`arch/wasm/` and `platform/web/`.** wasm32 builds a backend of its
  own (null stays the backend of every other CPU without one): one CPU,
  `ALIASED_MAPPINGS = false`, `HOST_THREADS = true`.
  - *Memory.* One linear memory of 1 GiB: statics and the stack below
    192 MiB, a 4 MiB framebuffer, a 256 MiB heap, then 512 MiB of frames.
    The kernel half is a fixed view of it: `KERNEL_BASE`'s low 32 bits
    are 0, so `phys_view`'s cast of `KERNEL_BASE + p` lands on offset
    `p` for any `p` below 4 GiB (one at or past it would wrap onto low
    memory; every caller today passes a frame the kernel allocated, and a
    bound in the backend is left for WA2), and `mem::map_kernel_range` asks the new
    `aspace::KERNEL_FIXED`/`fixed_kernel_pages` seam instead of mapping
    (false and inert on x86-64 and null). The heap's base and span moved
    from `mem::heap` to `arch::layout` for it.
  - *Address spaces.* A space is a software table, a map of `Leaf`s per
    handle (slot and generation, like x86-64's), and a user page is a
    frame of the linear memory reached only through the copy seams. This
    is a step short of 5.2's model, where each program has a memory of
    its own and a helper module copies between them: that waits for WA2,
    which has programs to put in them. Page tables cost no frames here.
  - *Time and interrupts.* The counter is the host's monotonic
    nanoseconds; the tick (100 Hz) is taken where the mask opens and
    where a CPU would sleep for one (`irq::enable`, `wait`, `halt`), and
    the host sleep is a deadline (`Atomics.wait`), never a poll. A late
    host wake comes back as an extra period, not a lost one.
  - *Machine.* The imports of module `lazyos` (console, clocks, random,
    sleep, exit, the case to resume at), a COM1 stand-in that hands the
    console a line at a time, and the isa-debug-exit port, which ends the
    run with the suite's verdict.
  `check_targets.py` and `check_leaks.py` treat the two trees as a
  backend; wasm32's default and SMP builds have no warning but dead code.
- **The suite runs in Node.** `python tools/wasm/run.py` builds the
  `LAZYOS_TESTS` kernel for `wasm32-unknown-unknown` and runs it with
  `tools/wasm/host/` (Node 22 or newer), parsing the same `TEST:` lines
  as `tools/test/run.py` (shared in `tools/test/protocol.py`). A case
  that stops the kernel is a FAIL and a fresh Worker resumes after it.
  CI: `.github/workflows/wasm.yml`. Result: **700 pass, 0 fail, 1133
  skipped**, of 1833 cases (x86-64 runs 1981; the rest are x86-only).
  Some of the passes are vacuous: a case whose device is absent (PCI,
  the Bochs display, a disk controller) returns early, as on a PC
  without it.
- **What is skipped, and why.** `kernel/src/tests/wasm_skip.txt` names
  each case with a reason, and the kernel prints
  `TEST:<name>:SKIP:<reason>` instead of running it:

  | Reason | Cases | What it waits for |
  |---|---|---|
  | `trusted` | 543 | the case hands the syscall surface kernel buffers; 523 of them also need one of the reasons below (the line names it), 13 fail for the pointers alone, and 7 would pass only because their device is absent |
  | `fork` | 359 | aliased mappings, or the copy-per-mapper model (WA2) |
  | `threads` | 75 | a switch to another task: a Worker per task (WA2) |
  | `linux-abi` | 65 | a WebAssembly ABI backend for the Linux personality (WA2) |
  | `program` | 60 | an ELF program; WebAssembly programs are WA2 |
  | `device` | 18 | PC hardware (PCI, ATA, i8042, IRQ lines) |
  | `disk` | 8 | a file system on a disk |
  | `native-abi`, `tables`, `heap` | 5 | the native ABI backend; page-table and heap frames, which x86-64 counts and this backend does not have |

  The trusted-pointer mode is off on wasm32
  (`user_ptr::set_trust_kernel_pointers` cannot turn it on), so a
  trusted case that ran would get the fault a program would. The x86-64
  run owns the `trusted` lines: with `--wasm-skips` (the default
  machine's CI leg) it fails when a case prints `INFO:trusted=` and is
  not listed (`tools/test/run.py`) or, unfiltered, on a `trusted` line
  naming no case, and notes a listed one that used no trusted pointer.
  Other machines are not held to it: a device can change
  which cases reach their buffers. The WebAssembly run owns the
  rest: a line naming no case fails it. Three cases were converted to
  `UserBuf` (`chmod_*`: the path is user memory); what made 38 more
  cases pass was the suite's
  helpers that touched a case's scratch user pages through raw pointers
  (the Messenger, registry, topics, label, credentials, sysinfo,
  endpoint and wait-set suites), which now go through `user_ptr`
  (`tests::{poke, peek}`); on wasm32 a raw pointer names the kernel's
  memory, not the program's.
- **Neutral fixes the run found.** Checks that named x86-64 numbers name
  the backend's: the signal handler frame's alignment
  (`psabi::CALL_BIAS`), the page-table count of a space, a 64-bit shift
  in the damage test, a stack address as a kernel address
  (`arch::layout::kernel_address`, test-only). The cases that spin for a
  tick with interrupts on take it through
  `tests::suite::spin_for_interrupt` (a spin on a CPU, a sleep to the
  tick on a Worker). A period that came due before `time::resync` stays
  owed to the tick, as a raised timer interrupt stays pending on a CPU
  (`irqwin_closed_outside_syscall` found it). `execmem`'s cases that run their x86 program
  (`B8 imm32 C3`) are gated to x86-64; the rest run everywhere.
- **Contract cases for the capabilities.** `arch_caps_aliased_mappings`
  (and a 20,000-round soak): with aliased mappings a word written through
  one mapping of a frame reads back through the other; without, a fork is
  refused before it takes a slot or a frame. `arch_caps_host_threads`: a
  wake of a realtime thread asks for the CPU, and with host threads a
  preemption point never switches away. Both pass on x86-64 and
  WebAssembly.
- **The S6 soak at millions.** `arch_aspace_map_soak` runs a million
  map/query/protect/unmap rounds (four million operations, about 2.5 s
  under TCG) and ten million with `--soak` (`LAZYOS_SMP_SOAK=1`, which
  `tools/wasm/run.py` takes too).
- **Front ends.** The target table's new `pending` field says what a row
  with a kernel backend but no image lacks; `LAZYOS_ARCH=wasm32`,
  `run_demo.py --arch wasm32` and the launcher's CPU box refuse with "the
  kernel backend runs its suite in Node (python tools/wasm/run.py);
  booting userspace is stage WA2".
- **Ending a program.** `_start` returning ends the task with 0; a trap
  or a refusal kills its process as x86-64's faults do
  (`signal::terminate_current`, `128 + SIGILL` or `SIGSYS`), so `wait4`
  sees it signalled. A Worker stopped on the `dead` path is replaced by a
  spare the runner starts ahead, which joins the pool only once it is up.
- **x86-64 is unchanged.** The default kernel built deterministically (no
  incremental build, one codegen unit) has the same 2632 functions with
  the same sizes and addresses, and identical `.text`, `.rodata` and
  `.data`, before and after.

Also not done in WA1b: `HOST_THREADS` is true but there is one Worker,
so `exec::switch` panics (the 75 `threads` cases); the run has no
second CPU. Left: the 543 `trusted` cases to convert to `UserBuf` (13
need only that; the largest users are the Linux suites, which also need
`linux-abi`);
`check_targets.py --casts` still counts 294 casts, none of which the
WebAssembly run showed to matter; the per-program memories of 5.2, a
Worker per task, the ABI backends and booting userspace (WA2).

## What WA2a changed

WA2a is the first part of stage WA2 (native userspace): task switching on
the WebAssembly backend and the native programs built for it. Booting the
services is WA2b (the list at the end).

- **A Worker per task, one at a time.** Each task runs on a Worker of its
  own: an instance of the kernel module on the one shared memory (the
  module imports it, `--shared-memory`, so the kernel is built with the
  `atomics` and `bulk-memory` features, which `tools/wasm/run.py` turns
  on), its `__stack_pointer` on the task's kernel stack below the frame
  `exec::new_kernel_context` put at its top. The CPU is a baton
  (`arch/wasm/threads.rs`): `exec::switch` and the tick run the
  scheduler as x86-64's gates do; if it picks another frame, the Worker
  parked at that frame is woken, or, for a context no Worker ran yet (a
  frame marked fresh), the host starts one at `lazyos_thread`; then the
  caller parks on its slot's turn word (`Atomics.wait` in the host's
  `take_turn`) until a hand-over names its own frame. Only the Worker
  holding the baton runs kernel code, so the single-CPU kernel's rules
  hold unchanged and `smp::count()` stays 1. What each context keeps
  across a park: its mask (x86-64 keeps it in the frame) and the syscall
  in progress; the tick's own flag ends before the hand-over. A Worker is
  named by the frame it parked at, not by its slot alone, because the
  suite can make a slot current on the boot Worker
  (`harness::switch_current`); a slot handed to a new task
  (`exec::forget`, from `kstack::claim_slot`), or whose task was reaped
  (`exec::reaped`), retires the Worker its last task left parked: the
  slot's generation moves on and its word is notified, so that Worker leaves its wait without running kernel code
  and the host gives it the next task it starts.
- **`HOST_THREADS` is false on WebAssembly.** WA1b set it true for 5.2's
  model, where the host schedules parallel Workers; with the baton the
  kernel's scheduler picks which Worker runs, so a switch is a switch to
  the neutral kernel and preemption points switch as on a PC. No backend
  sets it true now; the parallel model would.
- **The host** (`tools/wasm/host/`) makes a fresh 1 GiB shared memory per
  run, runs a task on an idle Worker or starts one as the kernel asks
  (`start_thread`; `end_thread` says a Worker was retired), and never ends
  one mid-run: ending a Worker and starting another for every task, a
  spawn and exit soak's thousands, now and then left a new Worker in Node
  that never came up (it stopped CI's run in a skipped case, the console
  some lines behind). It puts every Worker's messages back in order: each
  carries a number from one counter, taken while the Worker holds the
  CPU, so console lines, a trap and the run's end reach the judge in the
  order the kernel produced them. A stopped run ends all its Workers and
  drops their late messages, so a parked Worker of an old run cannot
  print into the next. The parking loop runs in the host (`take_turn`):
  a notify wakes every Worker waiting on a slot's word, and one woken for
  another frame, or retired, waits again or leaves there without running
  kernel code on a stack that may be another task's by now. The suite
  runs 22,461 tasks (20,000 of them in `task_switch_spawn_exit_soak`) on
  at most 12 Workers, idle ones reused (`WASM:THREADS` gives both); the
  whole run takes under four minutes here, where starting a Worker per
  task took several times as long. The default
  stall is 300 s: a soak of timed waits (`ipc_completion_soak`, 6,000
  rounds) takes about two minutes where a deadline ends at the tick.
- **The suite: 773 pass, 0 fail, 1062 skipped** (WA1b: 700/0/1133), about
  11 minutes on a desktop host. Of the
  75 `threads` cases 71 pass; the other four are listed with their real
  reason: `task_preempt_same_class_wake_bounded` spins with interrupts on
  and never enters the kernel, which nothing can interrupt on a Worker
  (`spin`, plan 5.4); `task_preempt_irq_wake_idle_latency` needs an IRQ
  line (`device`); `ipc_waitset_ns_deadline` and
  `vfs_unlock_soak_stalled_mount` need a deadline timer, which this
  backend lacks (`timer`: a 2 ms wait ends at the tick, 23 and 34 ms in
  two runs on a Windows host, and the soak's 100 µs naps last a tick, where a
  strict call meets another mount's names lock). The Messenger and IPC
  suites (`ipc_*`): 130 pass, 53 skipped (37 fork, 7 trusted pointers,
  4 Linux ABI, 4 programs, 1 timer); `ipc_messenger_*` 13 of 14.
  `ipc_messenger_syscall_timeout` had taken `ticks()` for a deadline in
  the past, which holds only where the tick count trails the monotonic
  clock (a PIT masked by `cli`), and was 1 (`POLL_DEADLINE`, the poll
  path, not a timed park) whenever the count was still 0 or 1; it now uses
  tick 2 and, if the clock has not passed it, sleeps until it has (at most
  30 ms, interrupts on). It passes on x86-64 in the full suite, the SMP
  suite and run alone.
- **Tests of the switch.** Two neutral cases (`preempt_wake_suite/pingpong.rs`,
  so x86-64 runs them too): `task_switch_ring_order_and_state`, three
  Realtime threads taking turns round a ring through block, wake and
  yield for 1000 rounds, each checking on resuming that its stack and turn
  count are as it left them, and the kernel task checking the order; and
  `task_switch_spawn_exit_soak`, 20,000 rounds of a thread that exits at
  once (on a reused slot, so on WebAssembly a retired Worker and a fresh
  one each round) beside a long-lived partner woken every round, with the
  free slots and live kernel stacks back at their start. The host's
  `take_turn` loop is `tools/wasm/host/turn.mjs`, with a Node self-test
  (`turn.test.mjs`, a step of `wasm.yml`): a named turn is taken, a stale
  Worker leaves, a turn taken as the slot moves on is given back, and a
  wake for another frame does not end the wait.
- **The programs build.** `python tools/wasm/programs.py` (a step of
  `wasm.yml`) builds every program in `user/` for the target table's
  `wasm32` row and checks each module in Node: it imports only
  `lazyos.syscall` and exports `_start` and its memory. The gate is
  `lazyos-sys`'s `raw/wasm32.rs` (the number and six argument words as
  64-bit parameters, the result as the return value). Its `cpu wasm32`
  lines are not in `syscalls.abi` yet: they are frozen in WA2b with the
  kernel's `syscall` export, once both halves exist, and until then
  `abi_convention.rs` checks that the table has none and holds
  `raw/wasm32.rs` to that shape;
  `page/wasm32.rs` is the kernel's 4 KiB unit. `user::entry!`'s one arm
  serves wasm32, `user::arch` has a wasm32 backend (the kernel's clock
  for `cycles`, `unreachable` for the faults, nothing privileged), and
  `user/build.rs` links a module with no entry there.
- **x86-64 is unchanged.** Built deterministically against the WA1b tip
  (no incremental build, one codegen unit, the same revision string), the
  default kernel has the same 2987 symbols with the same sizes and
  identical `.text`, `.rodata` and `.data` (the files differ only in
  their debug information's paths), and all 64 programs of `user/` are
  byte for byte the same.

Left for WA2b, in the order the boot needs them:

1. The kernel's half of the gate: a `syscall` export that writes the
   user frame at the top of the caller's kernel stack and enters
   `wasm_syscall_gate`, and a program role for a task's Worker (the
   kernel instance first, then the program module with `lazyos.syscall`
   bound to that export, then `_start`), where `lazyos_thread` now
   panics on a user frame.
2. The per-program memories of 5.2: a program's `AddressSpace` is its
   module's memory; the copy seams reach it through the host (or a
   multi-memory helper) and only on the task's own Worker; mapping and
   `sbrk` grow it; the paths that reach a foreign task's memory
   (`ipc/syscalls/usermem.rs`) go through kernel buffers the receiver
   copies out.
3. Loading a module: `image::validate` and `image::load` for `\0asm`, the
   kernel keeping the bytes for the host to compile.
4. The memory disk: the image build writing the OS volume with the
   table's `native` programs, handed to the kernel as `Handoff.ramdisk`
   (`block::mem` registers it, `fs::mounts` takes it first).
5. Decision 1's copy per mapper for shared `Buffer`s
   (`ipc::shared::map` refuses a second mapper today).
6. A boot mode in `tools/wasm/` that starts `init`, `messengerd`,
   `logd`, `confd`, `keyd` and `accounts` and reads their ready markers
   from the trace ring.
7. A deadline timer (a host sleep to the next deadline as well as the
   tick), which the two `timer` cases need; and 5.2's parallel Workers,
   a Worker per CPU under the SMP kernel, where `HOST_THREADS` is true.

## What WA2b changed

WA2b boots the services on the WebAssembly backend: `init` starts
`messengerd`, `accountsd`, `keyd`, `confd` and `logd` as WebAssembly
modules, each on a memory of its own, and each announces itself ready
(`python tools/wasm/boot.py`, a step of `wasm.yml`).

- **The gate.** The kernel exports `syscall` (`arch/wasm/program.rs`):
  the program's one import, `lazyos.syscall`, is bound to it on the task's
  Worker. A call writes the user frame at the top of the task's kernel
  stack (the number and six words, a resume marker as its `pc`), enters
  `wasm_syscall_gate` as a CPU's trap would, and returns the result word.
  A restarted call (`pc` one below the marker) runs again; a frame the
  kernel moved anywhere else (a signal handler) ends the task with
  `SIGSYS`, since a call cannot return to another place. The mask is open
  while the program runs, so the tick is taken on the way out of a call. A
  trap while the kernel was inside a call is a kernel bug and panics; a
  trap in the program's own code ends the task with `SIGILL`. The
  convention is frozen as five `cpu wasm32` lines of `syscalls.abi`, and
  `abi_convention.rs` holds both halves to them (`raw/wasm32.rs`'s import
  and `syscall5`, the kernel's export and the link line).
- **A program Worker.** `lazyos_thread` on a user frame instantiates the
  task's module (the host copies its bytes first, and gives it only
  `{lazyos: {syscall}}`), runs `_start` and ends the task with its outcome;
  `exit` ends it from inside a call as before. The module is loaded
  (`load_program`, the host's own copy) before `_start` runs
  (`start_program`), so nothing on the kernel's stack owns memory while
  the program runs. A space starts its program once: a thread or a fork
  child on it finds none and ends (as `SIGSYS`).
- **No host exception unwinds a program's frames.** A task that ended
  inside a call (`exit`, a kill) parks with its program's frames under
  the kernel's. Unwinding them with `Leave` would let a program's
  `catch_all` catch it and call the kernel without holding the CPU, so
  the host stops that Worker in its wait (`dead`) and the runner ends it;
  a Worker whose `_start` returned or trapped goes back to the pool (WA2's
  fix). The run's end (`exit`, the kernel's panic and power-off) posts
  its outcome and blocks the same way, never throwing.
- **Per-program memories.** A program's `AddressSpace` is a handle with an
  empty table marked with its module (`aspace/program.rs`): it never maps
  a kernel frame, and its pages exist only on the program's own Worker,
  where the copy seams reach them through the host (`user_read`,
  `user_write`), each range checked in 64 bits against the memory's size
  before it is narrowed. On any other Worker the space has no pages, so a
  user pointer into it is refused there, and a missing page is never
  filled from the kernel's frames (`aspace::fills_on_demand`, refused
  before a frame is taken or quota charged). `sbrk` grows the memory
  (`aspace::grow_private`, a no-op on x86-64); a program that grew its
  memory itself (`memory.grow`) gets no more from `sbrk`, whose break
  would run over its bytes. The loader charges the initial pages and the
  module's bytes to the uid against the space, refunded when the space is
  freed. A program's memory never shrinks, so its growth is charged as a
  high-water mark, in whole 64 KiB pages, by the backend's `grow_private`
  (`aspace::charges_private_growth`): `sbrk` then does not charge it.
  Native `sbrk` only grows (its step is unsigned, so a negative one is
  refused, `wasm_program_sbrk_never_shrinks`; the shrink branch it never
  reached is gone). What a program grows by
  itself is charged at its next call, before the call runs, and when it
  ends (`aspace::settle_program`, against the bytes the space was charged
  for); a program the quota refuses is killed by `SIGKILL`, and its
  growth is charged past the limit all the same
  (`quota::force_charge_for_slot`, refunded at the reap): its memory is
  held until then, and a uid that leaves such programs unreaped is
  refused its next charge (`wasm_program_self_grow_charged`, exactly once
  per growth, `wasm_program_self_grow_over_quota`).
  The host lets a program's memory go as it ends (`drop_program`); one
  that ended inside a call (`exit`, a kill) is on a Worker stopped under
  its frames, which is retired when the task is reaped (`exec::reaped`,
  under the table's lock before the slot is free), as its quota is
  refunded, not when the slot is next handed out; every program case
  checks the Worker is let go at the reap (`exec::worker_held`). The
  usermem calls that reach another task's memory refuse a program space for now; the copies keep
  `access_range`'s errno (`ENOMEM` stays `ENOMEM`).
- **The loader.** `image::load_module` reads at most 32 MiB of a module
  and checks it with `libs/wasmprog` before anything else sees it: the
  section order, exactly one import (`lazyos.syscall`, seven `i64` in, one
  out), exactly one memory with a maximum of at most 16384 pages (1 GiB),
  `_start` and `memory` exported, no start section, one code body per
  function; every count and length is bounded by the bytes left. A space
  takes one module only. The module is read 64 KiB at a time and
  validated with a pace (`validate_paced`), both calling `poll_point`.
  Its bytes stay on the kernel's heap until the program first runs, so
  the loader asks for them only while the heap keeps the reserve its
  infallible allocations need (`task::heap_keeps_reserve`, the test a
  new kernel stack passes), and refuses the spawn otherwise. Host tests
  cut and corrupt a good module at every byte and 200,000 times at random.
- **The memory disk.** `build_support/wasm_volume.rs` (the `wasm-volume`
  binary of `build-support-tests`) writes the USB RAM root's layout (an
  MBR, a FAT `/boot` with `lazyos.cfg`, an ext2 OS volume) holding the
  directories, the default account database and eight wasm programs (the
  five services, `init`, and the `messengerctl` and `confctl` their
  self-checks start);
  `platform/web/handoff.rs` places it at the top of RAM as
  `Handoff.ramdisk`, and the kernel mounts it as it mounts a disk.
- **Kernel stack overflow.** There is no guard page on WebAssembly, so
  a canary word sits at the bottom of every task's kernel stack, written
  as the stack is made (`exec::arm_stack`, from `KernelStack::new`;
  `exec::STACK_RESERVED` keeps it out of
  `kstack::high_water`); every hand-over, tick and interrupt window
  checks it, and the gate also checks the stack pointer (4 KiB of
  headroom) on its way in and out (`stack.rs`). An overflow stops the
  kernel at the next check, naming the stack.
- **The boot harness.** `tools/wasm/boot.py` builds a services kernel
  (`LAZYOS_SERVICES=1`) for wasm32, the programs and the volume, runs
  `host/boot.mjs` and judges the console (`judge.py`, self-tested by
  `test_judge.py`): each service's `INIT:READY name=<service>` line, none
  late, no panic, no stopped program, and a run that ended by seeing them
  all. The console mirrors every program's trace line; the trace ring
  itself is not read from the host.
- **x86-64 is unchanged.** Built deterministically against the WA2a tip,
  the default kernel has the same 2598 functions with the same sizes and
  identical `.text`, `.rodata`, `.data` and `.bss`; `.data.rel.ro` differs
  in 16 bytes, the line numbers of panic locations in the edited files, and
  the debug information in its paths and lines. All 64 programs of `user/`
  are byte for byte the same. That comparison predates the review rounds,
  which gave x86-64 inline no-op hooks (`exec::arm_stack`, `exec::reaped`,
  `aspace::fills_on_demand`, `aspace::charges_private_growth`) and moved
  the kernel-stack heap test into `task::heap_keeps_reserve`; it was not
  repeated after them.

The suite on WebAssembly: 786 pass, 0 fail, 1062 skipped, 23,724 tasks
on at most 11 Workers (the thirteen new cases: the loader on a
good module and on every truncation and byte flip, with its quota charge
and refund, a program space's isolation, a 4096-round space soak, the
stack guard and its canary, and `wasm_program_spawn_exit_soak`: 200
rounds of a program that returns, one that calls `exit` and one that
traps, each spawned and reaped, slots, kernel stacks and quota back where
they started; a program whose `sbrk` grew keeps its high-water
charge; a sweep of a program's recursion depth across the engine's
stack limit, a call into the kernel at the bottom; a program's own
`memory.grow` charged at its next call and at its end, 50 rounds, and
killed over its quota; `sbrk` refusing to come down; and a module the
loader refuses, before reading it, while the heap is held near its
reserve). The boot: the five
services ready by tick 22 (17 to 22 over runs), seven tasks on at most eight Workers, in about
a second of Node time after the build.

Left for a later stage:

1. Decision 1's copy per mapper for shared `Buffer`s: a mapping in the
   shared-buffer window (`0x7f80_0000_0000`) is refused in a program
   space (`map_page_in ... NoFrames` in the boot), so `logd`'s central
   subscription fails; the usermem calls that reach another task's memory
   also wait for it.
2. A deadline timer, and 5.2's parallel Workers (`HOST_THREADS` true).
3. Signal handlers in a program (a call cannot return to a handler),
   `fork` and threads (refused as above, after the creating call
   succeeded: an errno at the call is left).
4. A program that never calls the kernel holds the one CPU: no tick
   reaches it until the deadline timer (2). Its machine stack is the
   kernel's too: the gate first spends 2048 frames of it (`probe.rs`),
   each holding 16 words live across its call, so that a program that
   recursed until nearly out traps as its own fault before the kernel
   runs. Measured with `wasm_program_deep_call_soak` (a program's depth
   swept across the engine's limit, `CLOCK` and an `sbrk` at the bottom):
   a program recurses about 63,000 frames deep with no reserve and 57,000
   with it, so the reserve is about 390 KiB of the Worker's 4 MiB; the
   swept path stops the kernel with no reserve and passes with 16 frames
   (about 3 KiB). The reserve is that margin a hundred times over, sized,
   not proven: a kernel path deeper than it could still overflow mid-call
   and stop the kernel. Each
   program that ends by `exit` still costs a Worker end and start (the
   `dead` path); spares hide the start, not the churn.
5. The gate's restart path has no case of its own (no program in the
   suite makes a call that restarts).
6. The kernel suite's program cases start ELF images; they stay skipped
   (60, `program`) until they have wasm twins.

## What WA2c changed

WA2c gives programs on the WebAssembly backend shared buffers and a
deadline timer. Parallel Workers (`HOST_THREADS` true) are left for WA2d:
they invalidate the one-CPU statics the backend keeps (`HOME`, the mask,
`IN_GATE`, the turn words) and the sync rule of the copies below.

- **A shared `Buffer` is a copy per mapper** (decision 1 of the plan's 5.3,
  `ipc/shared/copies.rs`). A program's memory is its own, so no kernel
  frame can be one of its pages (`mem::ALIASED_MAPPINGS` false). A buffer
  mapped into a program space (`aspace::fills_on_demand` false) is a copy
  inside the program's memory: its range comes from the heap break, grown
  and charged as `sbrk` grows it, or from a spare range a closed copy left
  (a program's memory never shrinks). Closed copies' ranges are kept
  sorted and merged, reused best fit, and one that ends at the break is
  grown in place; `create` checks the registry and the per-process quota
  before it places a range, so a refused create grows nothing. The
  buffer's frames stay the canonical bytes, so references, quota, handle
  transfer and the wire format are unchanged. The copies meet the frames
  at their Worker's handoffs (`copies/sync.rs`). When the Worker gives the
  CPU away (`threads::hand_over`, before the wake), when its program ends,
  and when a copy is closed on its own Worker, the copies are pushed:
  compared page by page, and changed pages written to the frames, which
  marks every other mapper's copy stale. When the Worker takes the CPU
  back (after its park), and at gate exit for a copy made in that call,
  its stale copies are pulled, with the mask closed. So what the kernel
  writes into a copy during a call (a receive's result block, say) is the
  program's like its own writes, and a call that parks reads what others
  wrote meanwhile. This is exact under one Worker at a time, because a
  program that holds copies leaves the CPU only inside the kernel. A call
  that never leaves the CPU costs nothing: per-slot counts (`HELD`,
  `STALE`) let it pass without the registry's lock, and a sync is one
  host call per copy (`user_sync`, compare and copy in JS). An event ring
  both sides read without a call therefore behaves as on shared frames:
  the consumer's arm-then-look-again and the producer's
  write-then-look-at-armed each run while the other side is parked in the
  kernel (5.3's open question 2, answered for this model). The copies are
  kept in the buffer registry under its lock (no lock of their own: a
  `sync::Lock` taken under the registry's spin lock would put the mask
  back on its release, and a tick then would hand the CPU over with the
  registry held). One rule stands: only copies write a buffer that has a
  copy. No kernel code reads or writes a mapped buffer's frames on this
  backend; a write made straight to them (a device's DMA) would mark no
  copy stale, and the next push of a copy that lacks it would put the old
  bytes back. WA3's devices must mark copies stale.
- **The boot's central subscription stands.** Before WA2c the mapping of
  `logd`'s central ring failed (`map_page_in ... NoFrames`, seven times)
  and its central subscribe was refused. Now `logd` traces
  `LOGD:CENTRAL:READY feeds=<n>` (the feeds attached) once both
  subscriptions stand, and `judge.py` requires that line and fails a boot
  that logs a `map_page_in ... failed` line. `logd`'s one-time retry
  warning is a `LOGD:CENTRAL:RETRY` trace line, which fails nothing: a
  boot that never recovers misses the milestone (`test_judge.py` covers
  each). Leak checks that read the heap break (`messengerd`'s soak,
  `pkgd`'s recycle) now read what the user heap took (`user::heap_taken`),
  since a mapped buffer moves the break where it is a copy.
- **The deadline timer** (`arch/wasm/preempt.rs`, 5.2's doorbell Worker).
  The host runs one more Worker, the timer's: a kernel instance on a stack
  of its own (started before the first program runs). While a program
  holds the CPU in its own code, a word (`USER`) names it. The timer
  sleeps until the tick is 2 ms past due, then takes the CPU from such a
  program by one compare-and-swap on that word, writes the program's user
  frame where its next call's frame goes, and runs the tick for it through
  the scheduler gate (`gates::preempt_gate`), as a CPU's timer interrupt
  runs on the interrupted task. If another task is picked, its Worker
  runs; the program's Worker keeps running its code but no longer holds
  the CPU. It notices only when it next makes for the kernel (a call, or
  the end of `_start`), and the noticing is the host's, before any kernel
  frame is pushed (`host/enter.mjs`): the program's import, and the
  return from `_start`, swap the word back, or, when that fails, mark the
  slot's state noticed and wait for the turn of the frame it was taken at
  (`TAKEN_AT`), like any parked Worker. So the kernel is entered only by a
  Worker holding the CPU, and a program taken and then reaped never runs
  kernel code on its freed kernel stack: the host stops it there for good
  (its slot's generation moved on), and, as the slot is reaped, the kernel
  tells the host (`end_thread(slot, kill)`), which ends that Worker and
  starts a spare. `preempt::entered` panics if a reaped task's Worker is
  ever let in. A program picked again before it noticed simply goes on in
  its code (`preempt::resume_in_code`, from `threads::run`). With no
  program in its code the timer waits on a bell word with no timeout, so
  an idle machine costs it no wake-up. A program whose task holds buffer
  copies is not taken (its copies are exact only because it leaves the
  CPU inside the kernel, and a taken one would go on writing them), nor
  one while the tick is held; neither changes while the program runs its
  code, so the timer then waits on the bell too, which every return to a
  program's code moves on, rather than look again each period. Every boot
  service maps a buffer (`logd`'s central ring), so for them the timer
  changes nothing yet. A signal to a taken program waits for its next
  call, as for any program in its code (`SIGKILL` ends it all the same).
  The host's loop is `host/timer.mjs`; `timer.test.mjs`, `enter.test.mjs`
  and `sync.test.mjs` are steps of `wasm.yml`.
- **New cases.** `wasm_shared_buffer_copy_per_mapper` (a writer program
  creates a buffer and writes a word; a reader given the handle maps it,
  finds the word and answers; the writer sees the answer),
  `wasm_shared_buffer_churn_stays_flat` (500 creates and closes of a
  20 KiB buffer) and `wasm_shared_buffer_soak` (40 rounds of both, with
  slots, kernel stacks, quota, buffers, mappings, copies and spares back
  where they started). With the pull disabled, all three fail.
  `wasm_preempt_spinning_programs`: three programs, one that never calls
  the kernel and two that call it between spins of 40 million and of one
  million steps, while the suite's task sleeps 40 ticks one at a time;
  all are then killed, reaped and their Workers let go.
  `wasm_preempt_taken_program_ends`: a program spins 300 million steps
  with no call, then returns from `_start` (status 0) or traps (`SIGILL`),
  so it comes back to the kernel from its code after the timer took the
  CPU from it. `wasm_preempt_soak` runs twelve rounds of the first case, of six naps each, with slots,
  kernel stacks and quota checked flat. With the timer's take removed,
  the suite stops at the first of these (no output for 30 s). A Worker
  the timer took the CPU from may still enter the gate after its task
  was reaped, before the host ends it; its gate entry must then leave
  without a panic (its stack is gone). With the host's end delayed by
  300 ms, the old subtraction stopped the kernel ("subtract with
  overflow") in two of three runs and the fix passed four of four. That
  fix only hid the gate entry's frames on a freed stack; the host's
  `enter.mjs` (above) removed them, and the preempt cases pass with the
  same 300 ms delay.
- **The review's cases.** `wasm_shared_buffer_kernel_write_in_parked_call`:
  a program's receive times out with its result block inside its copy
  while a reader writes the buffer; both writes must survive, in the
  copy and in the frames (with the old gate-exit pull the result was
  lost). `wasm_shared_buffer_churn_varied_sizes`: 300 rounds of two
  buffers of 1 to 13 and 1 to 11 pages, the break grown by at most 25
  pages. `wasm_shared_buffer_refused_create_keeps_memory`: 640 creates,
  then refused ones, none moving the break. Both fail with the old
  placement. `wasm_preempt_pinned_program_waits`: a program spins and is
  taken, then makes a copy and spins about 400 ms more; from the copy on
  the timer takes nothing and steps once or twice (23 times with a look
  each period). `wasm_shared_buffer_call_cost` reports the
  cost of 20,000 calls: before the review 42.6 us a call with no copy and
  62.9 us holding a 64 KiB copy; now 42.1 and 42.2 us (the host's enter
  is in both).
- **A suite quirk.** The suite's programs are children of slot 0, which
  the reclaimer takes for "no parent", so a program the scheduler's sweep
  ended (as a killed program taken off the CPU is) may be reclaimed before
  the case reaps it; the timer cases accept that. A real parent is never
  slot 0.
- **x86-64 is unchanged in behaviour.** The shared-buffer code takes its
  copy path only where `ALIASED_MAPPINGS` is false; on x86-64 the new
  branches are constant-false. The rest is under `arch/wasm/`,
  `platform/web/` and the host. The x86-64 suite (`--wasm-skips`,
  `LAZYOS_RESET_OS=1`, WHPX) passes 1983 of 1983 on the tree with the
  copies (the timer's changes outside `arch/wasm` are under
  `cfg(target_arch = "wasm32")`; x86-64 clippy was rerun after them). No
  binary comparison of the x86-64 kernel was made this stage.

The suite on WebAssembly: 800 pass, 0 fail, 1062 skipped after the
two review rounds (792 before their eight cases; `wasm_shared_buffer_last_write_before_exit`
checks a write just before `exit` reaches the buffer, through the close of
the copy on its own Worker). The first full run after the host's
enter stalled in `wasm_program_deep_call_soak`: the probe's overflow
trap left the CPU held for a return from `_start` that waited for it;
`program.mjs` now tracks a call in progress, and the next full run
passed. The
timer took the CPU 24 to 26 times in the 40 naps of
`wasm_preempt_spinning_programs`, 8 to 10 times from the two programs
that end, and 44 times in the soak (the two calling programs take most
ticks themselves, at their gate exits). The boot: eight of eight pass,
`LOGD:CENTRAL:READY feeds=2` in each, no `NoFrames`, the five services
ready by tick 17 to 22, on at most nine Workers (the timer's is one).

Left for a later stage:

1. **WA2d: parallel Workers** (`HOST_THREADS` true), with the merge that
   copies then need: a program that runs while another changes the
   buffer. That merge is also what would let the timer take a program
   that holds copies: every boot service maps `logd`'s central ring, so
   a service that spins in its own code still holds the CPU.
2. `deadline_available()` stays false. The timer delivers the tick only;
   waits still end at a tick, so `ipc_waitset_ns_deadline` and
   `vfs_unlock_soak_stalled_mount` stay skipped (`timer`), and
   `task_preempt_same_class_wake_bounded` stays skipped (`spin`): its
   spinners are kernel threads, which nothing can take the CPU from.
3. A signal handler for a program the timer took is not run: the frame
   it would get is lost when the program goes on in its code. Handlers
   are not run in programs at all yet (from WA2b). A pending signal
   other than `SIGKILL` reaches a taken program, or one given the CPU
   back in its code, only at its next call.
4. A copy sync (a handoff, a close on the copy's own Worker, a program's
   exit) is one host call per copy under the registry's lock, with no
   poll point: a stretch with interrupts off that grows with the bytes
   the Worker's copies hold. A poll point would not shorten it: no
   syscall's span is open at a handoff, and a web poll window takes no
   interrupt.
   A program that grew its memory itself (`memory.grow`) gets no new copy
   past its break: the host moves no break over bytes the program took,
   so its create or map is refused
   (`wasm_shared_buffer_self_grown_gets_no_copy`). Where frames cannot be
   mapped twice, a buffer is copies or frames, never both
   (`wasm_shared_buffer_copies_or_frames`).
5. The usermem calls that reach another task's memory still refuse a
   program space. Signal handlers, `fork` and threads in programs, the
   gate's restart path and the ELF cases' wasm twins are as WA2b left
   them.

## What WA3a changed

WA3a puts the compositor on a canvas in a browser, with the page's
keyboard and mouse as its input. The login screen is WA3b, after WA4
(below).

- **The Worker runner runs in a page as in Node.** `tools/wasm/host/port.mjs`
  is the only file that knows which: Workers, the parent port, the clock
  and the random source come from `node:worker_threads` and `process` or
  from the page (a module Worker whose entry, `worker_page.mjs`, takes its
  data before it imports the kernel's Worker module). A page's Workers
  each read their own clock, so `now_ns` is kept monotonic across them
  through a shared floor. `runKernel` takes a memory its caller made (the
  page reads the screen from it), runs no watchdog for a page, and passes
  `news` on: where the screen and the input ring are.
- **The screen is the kernel's framebuffer, and the page copies what
  changed** (`platform/web/screen.rs`, `tools/wasm/web/screen.mjs`). Every
  `gfx::Framebuffer` writer (`fill_rect`, `write_pixel`, `blend_pixel`,
  `blit_region`, `scroll_up`, and so `clear` and the views) reports the
  bytes it wrote to `platform::framebuffer_written`; on the PC and the
  null backend `FRAMEBUFFER_DAMAGE` is false and the call and its sums
  compile away. The web backend marks the rows in a bitmap of 24 words and,
  the first time after the page last looked, sets a pending word and
  notifies it. The page waits on that word with `Atomics.waitAsync`, takes
  the rows on its next animation frame (atomic swaps, so a row written
  meanwhile is in this take or the next) and copies them, converted from
  B, G, R, x to opaque R, G, B, A (`ImageData` refuses shared memory, so a
  copy is needed anyway; 5.6), with one `putImageData` per run of rows. So
  the page draws once a frame at most, at the display's rate, only rows
  that changed, and never polls.
- **Input is a ring in the kernel's memory and a bell**
  (`platform/web/input.rs`, `tools/wasm/web/input.mjs`). A record is a
  port (the top byte) and 24 bits: a set-1 scancode for a key, a byte of a
  4-byte IntelliMouse packet for the buttons and the wheel, and the
  pointer's pixel as `x | y << 12`. The kernel decodes keys and packets
  with the PC's decoders (`input::keyboard`, `input::mouse`), so the raw
  bus, `inputd` and a bound compositor see what an i8042 would give them.
  The pointer is absolute (the browser's position): `input::mouse::place`
  publishes it as a tablet's `ABS_MOTION`, rounded so `inputd`'s scaling
  lands on the same pixel, with no acceleration and no guess at where the
  kernel's pointer is. The ring is drained where a CPU would take the
  controller's interrupt: at the tick (`tick_poll`), and when a Worker
  that sleeps for an interrupt (`arch::wasm::gates::sleep_to_tick`) is
  woken by the bell, which it waits on (`host wait32`) with the next tick
  as its timeout. A drain takes 256 records at most (`input::BATCH`), so
  the mask is closed for a quarter of the ring at a time; the rest wait
  for the next tick or wake, and a loss waits for the records before it.
  A lost record (a full ring, or a head more than a ring
  ahead of the tail or behind it, whose slots are then not read) lets every
  held key go, as the i8042's FIFO overflow does, and is told as
  `WEB:INPUT:DROP` at most once a second (with `try_print`, as `PS2:DROP`:
  the drain is an interrupt handler, and the code it stopped may hold the
  serial port's lock); a record of no port is counted and dropped. A loss
  is ordered among the records: the page writes nothing more until the
  kernel took it. Every place reaches the bus, even a repeat (`inputd`
  keeps its own position). The page sends all its input through one
  queue in the order it happened (`Outbox`): a batch the full ring refused
  holds back every later one, and goes once the kernel drained, which the
  page waits for (`Atomics.waitAsync`) on the lost word; the kernel clears
  that word after its drain and wakes the page (a host call made only
  then). No timer, and no animation frame, which a hidden tab never runs.
  A pointer move replaces a move still queued. Only past 4,096 queued
  records (a stall of seconds) is input lost: the queue is dropped and the
  kernel told, and it lets every key go, as the page forgets them. The page
  lets its own keys and buttons go when it loses focus, and captures the
  pointer while a button is down. A browser without `Atomics.waitAsync` is
  told so (`WASM:PAGE:FAIL`).
- **The gate's stack reserve comes from the host** (`stack_reserve`). A
  page's Workers have less machine stack than Node's 4 MiB: with Node's
  2048 frames `init` overflowed in Chrome. A page spends 512; Node keeps
  2048. Swept in Chrome 159 with `wasm_program_deep_call_soak` while the
  driver typed and moved the pointer for the whole sweep (5,700 keys,
  none dropped), so the tick's input drain, the bus publish and the wake
  ran under programs at the stack's edge: the kernel stops with a 1-frame
  reserve and passes with 8, 16, 32, 48, 64, 128, 256 and 512. 512 is 64
  times the smallest that passed; a program then recurses about 6,000
  frames deep, against 8,000 with a reserve of 128 or less. Swept the same
  way in Firefox 163 (about 4,900 keys taken before the suite ended):
  the same edge, 1 frame stops the kernel and 8, 16, 64, 128, 256, 512,
  1024 and 2048 pass, on a larger stack (a program recurses about 11,000
  frames with 128 or less, 9,000 with 512, 3,000 with 2048). With 8 to
  128 the fine walk made its calls at the stack's very edge (66 to 125
  program traps in a sweep); from 256 up only the coarse step overflowed
  (one trap, as in Chrome at 512), so a reserve of 8 is what was shown at
  the edge, and 512 holds by its margin over it. 512 stays for every
  page.
- **Firefox's stack overflow is an `InternalError`.** SpiderMonkey throws
  `InternalError: too much recursion` where V8 throws a `RangeError`, so
  until `host/program.mjs` read it as a trap (`trapped`, pinned in
  `sync.test.mjs`), the probe's overflow stopped the kernel in Firefox
  (`the kernel trapped inside a syscall`) instead of ending the program.
  Firefox's `error.stack` holds only the frames, so a trap's text is now
  the error and then its stack (`port.mjs`, `errorText`): that is how the
  class showed.
- **The page and its harness.** `tools/wasm/web/` is the page; it needs
  cross-origin isolation (COOP and COEP) for shared memory.
  `python tools/wasm/browser.py` builds the kernel with
  `LAZYOS_SERVICES=1 LAZYOS_XUID=1` (in `target/wasm-page`), a boot volume
  that adds `xuid`, `xdemo` and `inputd` (`wasm-volume --display`), serves
  the page on 127.0.0.1, drives Chrome or Edge headless over the DevTools
  protocol (`host/cdp.mjs`) or Firefox over WebDriver BiDi
  (`host/bidi.mjs`: Firefox has no DevTools protocol), both with Node's
  built-ins and behind one page interface (`host/browser.mjs`;
  `--browser chrome|edge|firefox` or a binary, each browser's output in
  `target/wasm-page/<browser>/`), Firefox on a throwaway profile
  (`-no-remote -profile`) whose processes alone are ever stopped,
  moves the pointer to a demo window, clicks it and types into it with the
  browser's own input events, and screenshots the canvas. The judge
  (`browser_judge.py`, self-test `test_browser_judge.py`) requires
  `XUID:UP:PASS`, `XDEMO:UP:PASS`, `inputd` reporting the pointer at the
  pixel the page named with the button down and up and the typed text, the
  canvas equal to the framebuffer pixel for pixel at both screenshots, the
  click changing at least half the clicked window, both PNGs passing
  `pngstats.py`, and the page itself reporting `crossOriginIsolated` (the
  COOP/COEP headers took in both browsers); `wasm.yml` runs it with the
  runner's Chrome (`--no-sandbox`) and then its Firefox. Keys reach
  Firefox as WebDriver values, from which it derives the `code`; both
  browsers gave `inputd` the same 35 records for letters, shifted
  characters and named keys once Enter was sent as WebDriver's Return
  (`\uE007` is the keypad's Enter), which `host/keys.test.mjs` pins.
- **The suite**: sixteen wasm cases. `tests/wasm_page.rs`: each writer's
  rows (a glyph's box once), other buffers untouched, one wake, 3,000
  random batches against their union; keys and the pointer to the raw
  bus, refused records, a loss releasing the keys before it and not the
  key after it, a head ahead of the ring or behind it read as a loss.
  `tests/wasm_wake.rs`: a sleeping CPU's wake takes the records and
  reopens the mask, takes a tick that fell due, 2,000 such wakes, a page
  that only waited for room let go of no key, a sleep ended by records,
  and a soak of 100,000 records. Two neutral cases
  (`input_pointer_place_*`: the absolute record, an inset logical screen,
  and every pixel of every screen size to 4096 surviving the rounding
  both ways); `tools/wasm/web/page.test.mjs` checks the page's map,
  swizzle, ring, encodings and the outbox (order kept behind a refusal,
  moves merged, a loss past its cap) in
  Node.

**The login screen needs WA4.** The greeter (`xui-app/src/bin/greeter.rs`)
and the session shell are `std` xui-app programs, which need the WASI
personality; `logind`'s console login starts the user's shell under the
Linux personality (BusyBox), so on this backend a right password ends
`LOGIN:DENIED reason=spawn-failed`. WA3b (the login screen and a scripted
login) therefore follows WA4.

Measured in headless Chrome 159 on Windows, the kernel and programs built
in the dev profile (optimized, with debug info); each cell is the range
over the harness runs of this stage (n is the samples in one run):

| What | Median | Worst | n |
|---|---|---|---|
| A draw: copy and `putImageData` of the damaged rows | 0.32 to 0.44 ms | 3.4 to 168 ms (the first draw, all 768 rows, during boot; the rest of one run at most 1.9 ms) | 37 to 46 |
| The kernel's first damage to the end of its draw (the wait for the animation frame included) | 1.7 to 13 ms | 150 to 182 ms (during boot) | 36 to 45 |
| An input sent to the end of the next draw | 1.5 to 12.9 ms | | 2 or 3 |

The same in headless Firefox 163 (the same build, five runs):

| What | Median | Worst | n |
|---|---|---|---|
| A draw: copy and `putImageData` of the damaged rows | 0.54 to 0.64 ms | 2.8 to 3.4 ms (the first draw, all 768 rows) | 32 to 50 |
| The kernel's first damage to the end of its draw (the wait for the animation frame included) | 2.1 to 2.8 ms | 4.7 to 7.3 ms | 31 to 49 |
| An input sent to the end of the next draw | 2.7 to 4.1 ms | 4.1 to 6.8 ms | 3 to 5 |

Firefox draws a little slower per row and has no boot stall of 150 ms
before its first frames as Chrome does. Its `performance.now()` is
coarser in an isolated page than Chrome's (5.6), so read its figures to
a tenth of a millisecond at best.

The canvas matched the framebuffer exactly every time it was compared,
in both browsers.
Copy syncs at handoffs (WA2c, Left 4), counted in the page for one run:
the compositor's Worker made 580 syncs over 96,171 pages, 55 ms in all
(0.1 ms each on average, 1.7 ms at worst; its 3 MiB copy took 0.34 ms
to compare when unchanged).

Left:

1. **WA3b** (done, "What WA3b changed"): the login screen and a scripted
   login.
2. **Safari is untested** (no Safari runs on the Windows host), so 5.6's
   "tested in Safari before WA3" is still open. Firefox 163 passes the
   harness and ran the WA0a spike (5.6).
3. The `wasm.yml` browser steps (Chrome, then Firefox over BiDi) have
   not run on a Linux runner yet.
4. Each pixel `write_pixel` or `blend_pixel` writes on this backend is an
   atomic read-modify-write of its row's damage word and a load of the
   pending word. The console reports a glyph's box once
   (`Framebuffer::{blend_unmarked, mark_written}`); `text.rs`'s surface
   path still reports each pixel. Neither cost was measured.
5. The input-to-draw number is from a debug-profile build with two
   samples, and is "to the next draw", not to the draw that shows the
   input.
6. Keys are mapped by physical position (`KeyboardEvent.code`) with `inputd`'s
   layout; keys with no set-1 code in the page's table (media keys, the
   Japanese and Korean extra keys) are dropped.
7. The front-end wiring of 5.5 (`run_demo.py --arch wasm32` serving the
   page, a launcher control) is not done.
8. The page sends canvas pixels (the whole framebuffer); the kernel moves
   them by the logical screen's offset (`mouse::set_origin`) and clamps
   them to its size. A scaled logical screen (HiDPI) is not mapped: on the
   page the scale is 1.

## What WA4a changed

WA4a gives the wasm kernel its WASI personality and starts the first
`std` program in the boot. The choices and their reasons are in
[`../arch-abstraction-plan.md`](../arch-abstraction-plan.md), 5.3,
decision 3; this is what the code does.

- **The table is a library.** `libs/wasiabi` lists every WASI preview 1
  import (`wasi_snapshot_preview1.*` and `wasi.thread-spawn`) with its
  exact parameter and result types, WASI's errnos and their Linux
  counterparts, the byte layouts (`fdstat`, `filestat`, `prestat`,
  `dirent`, `subscription`, `event`) and the rights bits the kernel
  reports. The kernel, `libs/wasmprog` and the build read it; host tests
  hold it to the `wasi` crate's constants.
- **A WASI module has a contract of its own** (`wasmprog::Kind::Wasi`):
  it imports a shared `env.memory` with a maximum, every function import
  is one the table serves with exactly its type, it may import
  `lazyos.syscall`, and it may have a start function and export
  `wasi_thread_start`. A native module keeps WA2b's contract. A space
  keeps its module's kind; a spawn whose personality does not match the
  module's kind is refused (`image::load_module`), so a native program
  never answers WASI calls and the reverse.
- **One export per import, one gate.** `build.rs` exports
  `wasi_<name>` for every table entry (`arch/wasm/wasi.rs`); each packs
  its parameters into the six words of a syscall frame (two 32-bit halves
  of a word where an import has more than six) and enters the program gate
  through `program::call(Gate::Wasi, ...)`, which the native `syscall`
  export shares. The gate runs `process::linux::wasi::dispatch` with the
  entry and exit work of a native call (signals, the deadline, the copy
  syncs). `proc_exit` never returns; `thread-spawn` answers `-EAGAIN`.
- **The handlers are the Linux personality's** (`process/linux/wasi/`):
  reads and writes go per iovec through `sys_read`/`sys_write`/`pread64`/
  `pwrite64`, files through the same `open_path`, `stat`, `cwd` and VFS
  calls, `poll_oneoff` through the poll scan and keyed wait (no polling),
  `fd_readdir` through the directory stream. WASI's arguments are the
  values the program passed: every pointer goes through the user-copy
  seam (`FAULT` outside the memory), counts are bounded (1024 iovecs and
  subscriptions, 4096-byte paths, a transfer's total within a `u32`),
  long fills take interrupts between steps (`random_get` every 4 KiB,
  `fd_readdir` every stream window, the preopens between opens), and a
  Linux error becomes WASI's errno by table. `irqoff` records a WASI call
  under a tag of its own, and `IRQOFF:MAX`, `SCHED:STUCK`, the lock-wait
  report and `PERF:BLOCKED` name it `wasi`.
- **The walk is POSIX's, not a lexical fold.** A `..` steps out of a
  directory only (`file/..` is `NOTDIR`), a trailing `/`, `.` or `..`
  means the name must be a directory (`path_open` adds `O_DIRECTORY`;
  `path_unlink_file` of `dir/` is `ISDIR`, of `file/` `NOTDIR`),
  `path_remove_directory` of a name ending in `.` is `INVAL` as Linux's
  `rmdir` (`cwd::names_dot`), and a path reaching `PATH_MAX` under its
  directory is `NAMETOOLONG`. `DSYNC`, `RSYNC` and `SYNC` are `NOTSUP`
  (the volume is write-back; `fd_sync` syncs). `fd_renumber` moves the
  preopen record once `dup2` succeeded, whatever the close of the old
  number says.
- **Preopens are the spawner's and are opened by the child.** `spawnv`
  takes a block of absolute paths in normal form (words 20 to 22 under
  `PERSONALITY_PREOPENS`; at most 8 and 1 KiB; only for a Linux spawn on
  wasm32, `EINVAL` elsewhere) and keeps it with the slot
  (`process/preopens.rs`) before the child can run
  (`task::spawn_linux_child_preopens`, beside its argument blocks). At its first WASI call the child opens each
  as itself (its stamped credential and label decide), as descriptors 3
  and up; a path it may not open is left out with a trace
  (`PROC:WASI:FAIL:... preopen not opened`). WASI paths resolve relative
  to a directory descriptor only: absolute paths and `..` past the base
  are `NOTCAPABLE`; removing the base itself is `INVAL`; the library
  alias of Linux opens (`/lib/x` found in `/system/lib`) is not applied,
  so a path names what it says. This scopes WASI's path calls and is no
  sandbox: a program that imports `lazyos.syscall` names absolute paths
  natively, and its identity is the boundary for both. The block and
  the open records go with the task (`forget_task_args`).
  `lazyos_sys::spawn::spawnv_preopens` is the caller's side.
- **The host copies at load, and compiles and instantiates at start**
  (`tools/wasm/host/program.mjs`; the compile moved to the start in the
  architecture review, below). For a WASI module it makes the shared
  memory (`initial` and `maximum` from the module's import) and binds each
  import to its kernel export through `bindImports`; an import it cannot
  bind is left out, so instantiation fails and the start is refused
  rather than run with a hole.
- **The first `std` program.** `tools/wasm/fixtures` builds `stdcheck`
  for `wasm32-wasip1-threads` with the prebuilt `std` (the target table's
  wasm32 `linux` triple), and the wasm OS volume carries it. `init`
  starts it as `user` with `/tmp` as its one preopen; it checks
  arguments, environment, both clocks and a sleep, an 8 MiB heap, files
  under `/tmp`, that `/system/etc/passwd`, a climb out of `/tmp` and a
  write under `/system/bin` are refused, and that a thread is refused
  cleanly. `judge.py` requires `INIT:WASI:SPAWN:PASS` and
  `WASI:STDCHECK:PASS`.

Measured (debug-profile kernel under Node, this host):

| What | Value |
|---|---|
| `stdcheck.wasm`, release, `-Os`, LTO, stripped | 115,150 bytes |
| Its run in the boot (`PROC:EXIT ... cpu_ms`) | 30 ms of CPU |
| Its memory: the module's import | 17 pages (1.06 MiB) initial, 16,384 (1 GiB) maximum |
| A small WASI program, spawn to reap (the suite's soak, 240 programs, two runs) | 20.0 and 20.2 ms each |

The spawn-to-reap time is an upper bound: the soak's parent looks for
the status once a tick, so most of it is the wait for the next tick, not
the compile, the instance or the calls.

The maximum is what `wasm-ld` writes for a shared memory by default; a
shared memory reserves its maximum up front, so each WASI program
reserved 1 GiB of address space (not of RAM). WA4b lowered it to 256 MiB
("What WA4b changed").

The suite gains ten wasm cases (`tests/wasm_wasi.rs`,
`wasm_wasi_files.rs` and `wasm_wasi_paths.rs`, modules assembled by
`wasm_wasi_modules.rs`): the path walk, listings resumed from their
cookies, `random_get`'s turns, each
call family answers, every bad value a program can pass is an errno, the
preopen's containment, files written and read back, a listing that fills
its buffer, a preopen moved by `fd_renumber`, a rename between two
directory descriptors and none out of them, flags that cannot take
effect refused, the spawner's preopen blocks checked, the module kind a
personality takes, and a soak of 240 programs (answering, with a
preopen, exiting through `proc_exit`, trapping) after which the slots,
kernel stacks, the memory charge and the preopen records are where they
started. `program.test.mjs` tests the host's binding. x86-64 behaviour is
unchanged: the spawn request grew three words the PC refuses to use.

Left:

1. **WA4b**: threads, buffer copies for a memory the program grows
   itself, the 26 files of decision 3 ported, `xui-app` and `lrplay`
   built, the first app reporting `UP` in the page. WA4b1 did the first
   two ("What WA4b changed").
2. **WA4c**: the core packages with `arch = "wasm32"`, `pkgd` and the
   launcher deriving preopens from the manifest's `files` rules,
   `core_apps.json` in the browser harness.
3. **WA3b** after them: the greeter, the session shell and a scripted
   login. What they need from WA4a is here: a WASI spawn with a stamped
   credential, arguments, environment and preopens.
4. `fd_fdstat_set_rights`, `fd_filestat_set_times`,
   `path_filestat_set_times`, `path_link`, `path_symlink` and the
   `sock_*` calls answer `NOTSUP` (a symbolic link is reported by
   `path_filestat_get` and `fd_readdir` and never followed: it could leave the
   preopened directory); the CPU-time clocks answer `NOTSUP`.
5. Rights are reported, not enforced: a descriptor's access is its open
   flags, as on Linux. One exception: `path_open` with `TRUNC` and no
   write right is `NOTCAPABLE` (a read-only open would drop the truncate).
6. Preopens are opened at the first WASI call. A program whose first
   kernel entry is a native call that opens a descriptor would find its
   preopens past 3, where wasi-libc stops looking; Rust's `_start` asks
   for its arguments first, so this does not happen today. Opening them
   at the first entry through either gate is the sturdier rule.
7. `poll_oneoff` reports `nbytes` 0 for a ready descriptor (the libc
   reads it as "some"); a hang-up sets `fd_readwrite_hangup`.
8. `random_get` has no size cap (WASI has none): it fills 4 KiB at a
   time with a poll point between, and every 64 KiB it runs the work a
   syscall's return does (the expiry of the ticks its windows latched)
   and yields, as `sched_yield` does. Measured in the suite: 64 MiB less
   one page in one call took about 7 ms and gave up the CPU 1022 times.
   Whether a yield hands over is the scheduler's choice (its passes), so
   the suite checks the turns offered, not another task's progress in
   them: a fill that lasts several ticks needs a memory larger than a
   suite should allocate. A large `fd_write` to ramfs still holds the
   CPU for its length.
9. The suite's readdir cases cover the multi-window path: its kernel
   looks 4 KiB of stream at a time, so a 300-entry listing takes several
   looks, each written out before the next, and the suite checks no look
   held more than one window's entries (`wasm_wasi_readdir_many_windows`);
   a listing resumed from a returned cookie, a cookie inside a record and
   one past the end are covered too (`wasm_wasi_readdir_resumes`).
10. **A directory descriptor's capability is the path it records, not
    the directory's inode.** The VFS keeps an open directory as its path
    string (`cwd::dir_path_of_fd`), and a WASI path resolves under that
    string. If the preopened directory is renamed and another created
    under its old name, the descriptor names the new one. That redirects
    a program, never lets it escape: everything is still resolved under
    the recorded path and checked against the program's identity. A
    preopen record whose descriptor no longer names its path (closed or
    replaced through a native call the record does not see) is dropped
    at its next use.

## What the architecture review changed

A broad review of the merged stack (A0 to WA4a) found holes in the
backend's limits and in tests that could not fail. What changed in
behaviour:

- **The overrun limit.** The deadline timer never takes the CPU from a
  program holding buffer copies (their bytes live in its memory, which
  no other Worker reads), so such a program spinning in its code with no
  call held the one CPU from every task, input and kill. Past
  `OVERRUN_PERIODS` (200 periods, 2 s) the timer now ends it as
  `SIGKILL`, its copies dropped unsynced, with a
  `PROC:WASM:FAIL ... overran` trace; the host waits on the bell with
  that timeout (`timer.mjs`). Every app holds copies of its window
  surfaces, so the limit binds apps too: 2 s of work with no call kills
  one, its unsynced drawing lost. The copy merge parallel Workers need
  (WA2d, folded into WA4b) is what can lift it; until then an app must
  call the kernel within the limit. With WA4b1's threads this holds for
  a program's only thread; one of several is taken instead (see "Merged
  with the review" under "What WA4b changed"). The timer's own stack has a canary
  like a task's, checked at every take.
- **The memory reservation.** A program grows its memory itself
  (`memory.grow`, no syscall), so growth escaped the uid's quota. The
  loader now charges the module's declared maximum when it loads it:
  growing within it charges nothing more, and a load past the quota is
  refused. A native program may declare at most 64 MiB
  (`NATIVE_MEMORY_MAX`; `user/build.rs` links every program with
  `--max-memory` at that), a larger one is refused; a WASI program's
  maximum is clamped to 256 MiB (`WASI_MEMORY_MAX`, where `wasm-ld`
  writes 1 GiB). Merged with WA4b1, a WASI program is no longer charged
  its maximum: its `memory.grow` is routed to the kernel and charged as
  it happens (see "Merged with the review" under "What WA4b changed"), so
  several apps fit one uid's quota. A WASI program's heap break
  starts past its initial memory (it was 0), what `sbrk(0)` answers; its
  buffer copies go at the memory's end and its `sbrk` is refused (WA4b1,
  below), so no copy lands on what the program uses.
- **The compile at start.** `load_program` only copies the module's
  bytes (and makes a WASI program's memory); `start_program` compiles
  and instantiates it once the program holds the CPU as a user task, so
  the deadline timer can take the CPU during a long compile (it was done
  inside the spawn call, with nothing else running; 7 ms for the 24 MB
  kernel module, 0.5 ms for `pkgd`, measured in Node 24). A module that
  does not compile ends its program (status 159, `SIGSYS`).
- **The gate's exceptions.** A program's `catch_all` or `try_table`
  catches any JavaScript exception thrown through it, a JavaScript
  `RangeError` included; only an engine trap passes. The gate turns
  every exception from a kernel export but its own `Leave` into a
  genuine trap (`gateWith`), so a program cannot catch the kernel
  failing and call it again. Exception handling in modules stays
  allowed.
- **Bounded work.** `wasmprog` looks a type or function up from 256
  checkpoints per section rather than rescanning from entry 0 (64 imports
  over 65,536 types took two million steps inside the spawn call);
  `fd_readdir` writes each stream window out before the next look, so
  the kernel holds one window's entries whatever buffer the program
  gives; a buffer copy's record keeps its buffer's frames, so a handoff's
  sync no longer scans every buffer per copy; `spawnv` refuses preopens
  before reading their words where they are not allowed.

The suite: WA4a's run was 828 pass, 0 fail, 1063 skipped; after the
review it is 858 pass, 0 fail, 1046 skipped (13 new cases, 3 renamed, 17
moved off the skip list: 15 cases that forked only for a task slot now
use a parked kernel thread, and two `spawnv` cases whose real blocker
was a raw-pointer poke into the kernel's memory, not a disk). New cases
cover the overrun (native, WASI, soak), the reservation, the compile
refusal, a WASI program mapping and exchanging a buffer, a WASI spinner
taken and killed with its preopen, a WASI deep-call sweep with
`path_open` and a 64 KiB `random_get` at the stack's edge, the readdir
window bound, `spawnv`'s preopen words from user memory, and the WASI
tag of interrupts-off spans. WA2d (parallel Workers) is folded into
WA4b, which needs them for threads.

## What WA4b changed

WA4b is split. Its first part (WA4b1, this section) gives a WASI program
threads and a memory it may grow beside the kernel's buffer copies; the
second (WA4b2) ports the 26 gated files and builds `xui-app` and `lrplay`.
The choices and their reasons are in
[`../arch-abstraction-plan.md`](../arch-abstraction-plan.md), 5.3; this is
what the code does.

- **The loader routes a WASI program's waits to the kernel**
  (`libs/wasmprog/src/waits.rs`, `code.rs`, `sections.rs`). It decodes
  every function body (the core set, bulk memory, SIMD, atomics) and
  rewrites each `memory.atomic.wait32`, `wait64` and `notify` into an
  `i32.const` of its static offset and a call of one of three helpers it
  appends: the helper adds the offset to the address (in 64 bits, so no
  wrap), calls an added import
  (`lazyos.atomic_wait32`, `atomic_wait64`, `atomic_notify`) and executes
  `unreachable` on a negative answer, so a wait the instruction would trap
  on still traps. Every function index past the imports shifts by three
  (calls, `ref.func`, exports, the start, element segments, global
  initialisers); the `name` section is dropped. A module with an opcode it
  does not know (exception handling, GC, `call_ref`), a misaligned wait,
  or a function or type index it does not have is refused, never
  half-rewritten. The output has a bound once the sites are counted (twice
  the module, as each moved index may take a byte more, and 8 bytes a
  site); the heap is asked for twice the module before the count and for
  the bound before the rewrite, which writes into one buffer of that size,
  and every loop over the module is paced. A module with no waits is loaded as
  it was. The boot traces `PROC:WASM:WAITS sites= grows= helpers= bytes= was=`.
- **The kernel parks a wait** (`process/linux/wasi/atomic.rs`): it reads
  the word through the user-copy seam (`TRAP` when it is outside the
  memory or not aligned), answers 1 when it differs, 2 for a timeout of
  0, and otherwise parks on the Linux futex queue keyed by the space and
  the address until a notify, the timeout or a signal (answered 0, so the
  program looks at its word again). The compare and the park are one step
  with the mask closed. A notify wakes up to its count and answers how
  many.
- **A thread is a task of the program's process**
  (`process/linux/wasi/thread.rs`). `wasi.thread-spawn` starts one with
  `spawn_thread_sharing` (the space, the descriptor table and the
  directory shared); its start argument rides in the new context's stack
  word, and its id is its slot. The creator's Worker posts the compiled
  module and the shared memory to the runner (`share_program`), which
  hands them to the thread's Worker before it starts (`workers.mjs`,
  `program.mjs` `adopt`); that Worker instantiates the module on the
  same memory and calls `wasi_thread_start(tid, arg)`. A thread that
  returns ends alone; `_start` returning or `proc_exit` from any thread
  ends them all (`exit_process`: `exit_thread_group`); a trap in any
  thread ends the program. A module without `wasi_thread_start` is
  answered `NOSYS`; no free slot is `AGAIN`.
- **Copies are counted per program memory, not per task**
  (`ipc/shared/copies.rs`, `copies/sync.rs`): every thread shares the
  memory, so a handoff on any thread's Worker pushes and pulls all of its
  copies, and the deadline timer reads the memory's pin
  (`threads::program_of`).
- **A copy goes at the end of a memory the program grows itself**
  (`copies::place_at_end`, `aspace::program::append`, the host's
  `user_append`). For a WASI program the kernel reuses a spare range, or
  grows the shared memory by whole 64 KiB pages with one `memory.grow`
  (atomic against the program's own, so the range is no one else's),
  charged to its uid as the program's own growth is (see "Merged with
  the review" below); the rest of the last page
  stays a spare. Its
  `sbrk` is refused: the break would walk over the libc's bytes, and a
  thread's Worker cannot know how far the libc grew.
- **An app's memory has a ceiling of its own**: a WASI program's maximum
  is lowered to `limits::WASI_MEMORY_MAX` (256 MiB) whatever it declares,
  the host making the shared memory with that maximum (a smaller one
  satisfies the import); a module whose initial memory is past it is
  refused. The fixtures link with it (`tools/wasm/fixtures/build.rs`) and
  `programs.py` reads every fixture's declared maximum back.
- **The boot runs threads in a `std` program.** `init` starts a second
  fixture, `threadcheck`, as `user` after `stdcheck`: spawn and join, a
  `Mutex` four threads contend for, a `Condvar` ping-pong, a timed wait,
  a channel and a `Barrier`, and a churn of 40 threads. `stdcheck`'s
  thread prints and writes a file under `/tmp` that the main thread reads
  back. `judge.py` requires `INIT:WASI:THREADS:PASS` and
  `WASI:THREADCHECK:PASS`. Both pass in Node, Chrome and Firefox.

Measured (debug-profile kernel; fixtures release, `-Os`, LTO, stripped):

| What | Value |
|---|---|
| `stdcheck.wasm`, routed by the loader | 118,820 to 110,603 bytes (19 sites, 3 helpers) |
| `threadcheck.wasm`, routed | 105,364 to 98,254 bytes (69 sites, 3 helpers) |
| The rewrite, on the host in release | about 0.9 ms a module |
| `stdcheck`'s run, from its first line (Node, Chrome, Firefox) | 189, 212, 202 ms |
| `threadcheck`'s run (Node, Chrome, Firefox) | 1100, 611, 613 ms |
| Memory at the end of the run: `stdcheck` (after its 8 MiB heap step), `threadcheck` | 149 pages (9.3 MiB), 177 pages (11.1 MiB) |
| The largest memory an app reserves | 256 MiB (was 1 GiB) |
| A thread, spawn to exit (the suite's soak, 1056 threads) | 7.5 ms, 6.6 waits parked each |
| A WASI program with 24 copies and its growth (the copy soak) | 14.8 ms, spawn to reap |

The thread and program times are upper bounds: the parent looks once a
tick. `threadcheck`'s run in Node is mostly its churn and its 30 ms timed
wait under a loaded host.

The suite gains eleven wasm cases: `wasm_threads.rs` (modules assembled
by `wasm_threads_modules.rs`, whose waits are the `memory.atomic`
instructions themselves) checks spawn and join, a contended lock, a
ping-pong through one word, every answer and trap of a wait and a
notify, five ways a program with threads ends (`proc_exit` from `_start`
or from a thread, `_start` returning, a trap in a thread, `proc_exit`
while both threads spin in their own code) and a soak of 1056 threads,
more than the task table's slots, after which the slots, kernel stacks,
memory charge and Workers are where they started; the spawn, lock and
ping-pong cases require that waits parked in the kernel, and fail with
the routing removed. `wasm_wasi_copies.rs` checks copies interleaved
with the program's growth, the rest of a page reused, a copy a thread
writes while its creator stays parked and the peer's answer it reads,
the cap, a copy refused at the maximum, and a soak with the buffers,
copies, spares and memory charge flat; with the old placement the first
and the soak fail. The wasm suite: 839 pass, 0 fail, 1063 skipped.
`program.test.mjs` tests the waits' exports, the append and a thread's
adopted program; `test_judge.py` and `test_programs.py` the new lines and
the memory maximum. x86-64 behaviour is unchanged: the arch seams it
gained (`grows_itself`, `append_private`) answer false and `None` there.

Left:

1. **WA4b2** (done, "What WA4b2 changed"): the gated files ported,
   `xui-app` and `lrplay` built for `wasm32-wasip1-threads`, the first app
   reporting `UP` in the page through the compositor.
2. **Threads of a program never run at once**, and a program that holds
   buffer copies (every app: its surfaces) is never taken by the deadline
   timer at its deadline, so one compute-bound thread holds the only CPU
   until its next call, or until the overrun limit (2 s) takes it. A
   worker thread that decodes or lays out should make calls (a yield, a
   wait) as it goes. Parallel Workers (WA2d) lift both.
3. A spawn refused for want of a slot (`AGAIN`) is not a suite case:
   filling the 1024 slots would start as many Workers.
4. A thread's Messenger handles are its own (the table is per task slot,
   as on x86-64), and it opens no preopens (wasi-libc reads them on the
   main thread).
5. A native program that grew its memory itself still gets no copy
   (`wasm_shared_buffer_self_grown_gets_no_copy`): its break is the
   kernel's, and nothing grows past it but `sbrk`.
6. A routed module loses its `name` section, so a trap's stack shows
   function indices; the rewrite holds both modules in the kernel heap
   for a moment, refused when that would eat the heap's reserve.
7. **Every thread of an app is unpreemptible at its deadline while the
   app holds copies**: the pin is per memory, so the deadline timer takes
   none of its threads (item 2) before the overrun limit. A thread the timer took *before* the first copy
   still runs its code on its Worker (a Worker cannot be paused, WA2c), so
   placing a copy gives the CPU away until no thread of the program is in
   that state (`preempt::settle`, the suite's
   `wasm_wasi_copy_waits_for_a_taken_thread`): a thread that spins
   without a call holds the copy back until it calls, as it would hold
   the CPU once copies existed. WA2d's merge lifts both.
8. Handoffs between threads of one program skip the copy push (one
   memory); the next handoff to another program or a kernel task pushes.
9. No per-uid limit on threads beyond the task table and the memory
   quota; a thread opens no preopens of its own (item 4), and a signal
   that wakes a wait is answered as a wake (0), not as a trap.

### Merged with the review

WA4b1 and the architecture review changed the same seams; merged, one
rule holds for each:

- **Memory is charged for what it is, never grown unseen.** The review
  reserved a program's declared maximum at load because the program's
  own `memory.grow` escaped the quota; WA4b1 grows a WASI memory at its
  end for the kernel's copies. Kept as it was, every WASI app (wasm-ld
  declares 1 GiB, capped to 256 MiB) would reserve 256 MiB, and a
  session of a shell, a greeter and five apps as one user would not fit
  a non-root uid's default quota (370 MiB in the Node boot, a few
  hundred MiB in a page). Merged, the
  loader routes a WASI program's every `memory.grow` to the kernel as it
  routes its waits (`wasmprog::waits`: a call of a fourth added import,
  `lazyos.memory_grow`, of the instruction's own type, so no helper;
  `PROC:WASM:WAITS ... grows=`), and `aspace::program::grow_pages` grows
  the memory at its end through the same `append` a copy uses, charging
  the pages first; refused by the quota or the maximum, it answers -1 and
  charges nothing. So a WASI program's uid is charged its initial memory
  and module at load and each growth, its own or a copy's, before it
  happens: no growth is unseen, so #1094's bypass stays closed with no
  window, from any thread (a thread the timer took in its own code waits
  for the CPU to grow). A native program is not rewritten and keeps the
  review's rule: its declared maximum, at most 64 MiB, is charged at
  load. `settle` stays the check that no memory passed its charge. The
  cases: `wasm_wasi_quota_six_programs_start` (six programs of one uid,
  each declaring 1 GiB and growing 3 MiB, start under a 64 MiB limit,
  charged 17 pages and the module each at load and the 3 MiB as they
  grow, four rounds flat; with the maximum charged the first is refused),
  `wasm_wasi_quota_growth_refused` (a growth past the quota answers -1,
  the next that fits starts where the memory ended; with the growth left
  uncharged, `settle` kills the program instead) and
  `wasm_wasi_copy_charged` (a 64 KiB copy moves the charge by its page)
  and `wasm_wasi_quota_thread_grows` (a thread's eight grows beside a
  `_start` holding a copy are charged page by page, in rounds).
  The fixtures each have one grow site (the libc's `sbrk`): routed,
  `stdcheck` goes from 118,820 to 110,634 bytes and `threadcheck` from
  105,364 to 98,283 (31 and 29 bytes more than with the waits alone),
  and both pass as `user` in the boot, `stdcheck` after its 8 MiB heap
  step.
- **The overrun limit and threads.** A copy holder's threads are never
  taken at their deadline, so a worker thread computing for more than 2 s
  while its app holds a surface would have had the whole app killed.
  At the limit the timer now ends a program only when the overrunning
  thread is its only one (`PROC:WASM:FAIL ... overran`, as the review
  had it): alone it can neither see its copies change nor be helped by
  a thread of its own. One of several threads is taken as any thread is,
  its program left running (`PROC:WASM:OVERRUN task=.. ms=.. action=taken`):
  its siblings get the CPU, and it is given the CPU back in its code when
  picked. Its Worker writes the memory off the CPU until it calls, so
  what it writes into a copy meanwhile may reach the buffer late, or be
  replaced when a peer's change is pulled into the memory: its program's
  own loss, in buffers only its program and its peers map; a copy
  placed meanwhile still waits for it (`preempt::settle`). The case
  `wasm_overrun_thread_taken` runs a thread that spins with no call
  while `_start` holds a copy and sleeps: the thread is taken at the
  limit, `_start` sets the word that releases it, and the program ends
  with 0 (an overrun ended it with 137 before), 8 rounds with slots, stacks, memory,
  buffers and copies flat. A new thread counts from its spawn, before it
  first runs (`exec::adopt_thread` sets its program word): in
  `wasm_overrun_creator_taken` `_start` spawns and at once spins until
  the thread sets a word, and is taken, not ended (137 without it). A
  thread reaped before it ever ran has that word cleared at its reap
  (`threads::retire`), or the slot's next task would sync a dead
  program's copies at its first tick (`wasm_threads_unrun_reaped`).
- **The compile at start and threads.** `start_program` compiles the
  module in the program's time; a thread's Worker gets that compiled
  module from its creator (`share_program`, asked only from a call of
  the program's, so after the compile).
- **Copy counters per memory, wasm only.** The review's `HELD`/`STALE`
  words exist only on WebAssembly; WA4b1 keys them by program memory
  (`tables_id() - 1`), and a copy's record keeps its frames (the
  review's) under its memory, not its task.

The wasm suite merged: 877 pass, 0 fail, 1047 skipped.

## What WA4b2 changed

WA4b2 is the second half of WA4b: the LazyOS code of the apps compiled in
for WASI, every app built for `wasm32-wasip1-threads`, and the first app
up in the page. The choices are in
[`../arch-abstraction-plan.md`](../arch-abstraction-plan.md), 5.3; this is
what the code does.

- **A WASI program is on LazyOS.** `lazyos_sys::detect::on_lazyos` answers
  true for `wasm32` WASI: such a program imports `lazyos.syscall`, which
  only the LazyOS kernel binds, so another runtime refuses to instantiate
  it rather than run it. That is the seam the apps and LazyRAD needed:
  `rhai-lazy`'s Messenger `gate` and event-ring streams build for `wasm32`
  beside `x86_64`, `lazyos-sys`'s `Pollable` for WASI (its `std` has
  `std::os::fd`), and `xui-app`'s backend parks on the kernel's doorbells
  and notifications through `lazyos-sys` unchanged. No new interface, no
  MIDL change, no syscall.
- **One cfg for the apps' kernel code.** `xui-app/build.rs` sets
  `cfg(lazyos_os)` for the Linux triple and for WASI; the backend's call
  lane and wake-up, `notify`'s `Watch` (an endpoint descriptor and
  `poll`, which wasi-libc serves through `poll_oneoff`) and Settings'
  version and image id use it. Code over descriptors (`platform::webd`,
  `lightview`, `urilist`'s byte paths, `atomicfile`'s directory sync, the
  explorer's name reservation before a move) is `any(unix, target_os =
  "wasi")`. Settings reads its version from `/proc/version`
  (`xui_settings::system::version_from_proc_version`), WASI having no
  `uname`; that needs a preopen of `/proc`, which WA4c derives from the
  manifest.
- **What a WASI program creates is its owner's alone.** WASI cannot ask for
  a mode, so `path_open` creates files 0600 and `path_create_directory`
  directories 0700 (they were 0666 and 0777 less the umask): the private
  modes the apps ask for on the PC (`atomicfile`, LazyAgent's store, the
  print spool) hold in a WASI build. `wasm_wasi_creates_private` checks
  both with the umask at 0.
- **Every app is built.** `python tools/wasm/apps.py` builds every bin of
  `xui-app` but `xui-term`, and `lrplay` and the LazyRAD IDE, through the
  target table's wasm32 `linux` triple (release, `target/wasm-xui` and
  `target/wasm-lazyrad`), checks each module with the WASI rules
  (`programs.wasi_problems`: the imports, the exports, a maximum within
  256 MiB, which both workspaces' `build.rs` link) and prints the sizes:
  39 modules, 0 problems. All 39 also pass the kernel loader's checks and
  its wait routing (`wasmprog::validate` and `waits::route`, run on the
  host). The three webd demos build too; they need webd, which the page
  does not have.
- **The first app in the page.** `programs.py --apps` builds the
  Calculator (`apps.APP`), the page's volume carries it at
  `fhs::bin::XAPP`, and `init`'s WASI self-test starts it as `user` with
  `--client` and no preopen, its manifest naming no files
  (`INIT:WASI:APP:PASS`; the services volume has none:
  `INIT:WASI:APP:NONE`). Its window waits for `xuid` in the kernel
  (`WaitFor`), so the order of the starts does not matter. It runs
  unlabelled, so its Messenger reach is that of an unconfined `user`
  program, wider than its package's label (packages and their labels are
  WA4c). The browser harness
  waits for `CALC:UP:PASS`, clicks `7 + 2 =` on its keypad, and the judge
  requires `CALC:RESULT:9`, the canvas equal to the framebuffer, and the
  display changed (`app.png`). An xui app on `wasm32` reports its memory
  at its first frame (`<CHANNEL>:WASM:MEM pages= bytes=`).

Measured (debug-profile kernel; apps release, `opt-level = "z"`, fat
LTO, stripped):

| What | Value |
|---|---|
| `xui-calc.wasm`, routed by the loader | 2,704,898 to 2,603,516 bytes (44 sites, 3 helpers) |
| The rewrite of it, on the host in release | about 13 ms |
| Its start, from `init`'s spawn line to its `UP` line, as the driver saw both (Chrome, Firefox) | 219 ms, 383 ms |
| Its memory at its first frame (surfaces included) | 63 pages (3.9 MiB) |
| The other apps | 0.06 MB (`xui-m0`) to 7.2 MB (`xui-pdf`); most 2.5 to 3.3 MB; `lrplay` 6.2 MB, the IDE 7.7 MB |
| The release build of all 39 | 3 min 46 s (`xui-app`) and 1 min 40 s (LazyRAD), `CARGO_BUILD_JOBS=6` |

Left:

1. **WA4c** (done, "What WA4c changed"): the core packages with
   `arch = "wasm32"`, preopens from the manifests' `files` rules, the apps
   started through `init`'s launch with their labels, the core apps in the
   browser harness.
2. **Process spawning from an app**: `std::process::Command` is
   `Unsupported` on WASI, so what spawns a child (the LazyRAD IDE's
   player and its stderr tap, the Playground's `rhai`, the explorer's
   opener) needs `spawnv` behind its seam; the Terminal (`xui-term`, a pty
   and job control) stays out.
3. A WASI program cannot set a mode (std answers `Unsupported`):
   `atomicfile` takes that as done, so a file it replaces becomes 0600; an
   archive's modes are not restored and `printd` cannot tighten a spool
   directory it did not create. The explorer's copies and moves still fail
   on WASI (they set the copy's permissions and `canonicalize`, which WASI's
   std lacks) and every drop is taken as a copy (a volume's `dev` is
   behind the unstable `wasi_ext`): Files is WA4c's to fix.
4. Settings' version needs `/proc` preopened (WA4c derives it); its source
   revision is `uname`'s alone and shows nothing in a WASI build.
5. Mail (`tokio` sockets, SQLite's C) and webd stay out, as decided in
   5.3.
6. The Calculator's place in the page is the compositor's cascade, so the
   harness clicks its keys at fixed points, as it does the demo window.
7. Items 2 to 9 of WA4b's list stand: one CPU for every thread, and an
   app with surfaces is never preempted at its deadline, only at the
   overrun limit ("Merged with the review").

## What WA4c changed

WA4c makes the page's apps packages: built for `wasm32`, installed by
`pkgd` at boot, launched through `init` with their labels and with the
directories their manifests name. The choices are in
[`../arch-abstraction-plan.md`](../arch-abstraction-plan.md), 5.3; this is
what the code does.

- **A package for `wasm32` carries a module.** Its entry `binary` is
  `bin/<short>.wasm`; `lazypkg`'s validator, `pkgbuild` and `pkgmanifest`
  require that suffix for `arch = "wasm32"` and `.elf` for every other
  arch, so a package cannot name the other CPU's program kind.
  `tools/wasm/packages.py` packs the page's core packages from the same
  trees as the PC's (`tools/xui/core_packages.py` renders the manifest with
  the arch): Calculator, Docs, Paint, Picture Viewer (a LazyRAD form on
  `lrplay`, its project in `resources/`) and Settings, written to
  `target/wasm-pkg/core` beside a `core.lst`, so the PC's set is never
  touched. `programs.py --apps` builds the five modules and packs them.
- **`pkgd` installs them in the page.** The page's volume
  (`build_support/wasm_volume.rs`, `--display <packages>`) embeds the
  packages and their list as the PC's image does, and carries `pkgd` and
  `mimed` instead of the WA4b2 Calculator binary. `pkgd` provisions them at
  boot on the wasm volume (`arch::RUNNING` is `wasm32`), loads each
  `app:<id>` label and announces the pass `done`.
- **Preopens come from the manifest.** A WASI program reaches files only
  through the directories it starts with. `init`'s `launch_installed`
  derives them on `wasm32` at each launch from the manifest `pkgd` stored
  (`pkgstore::preopens::derive`): the install directory first, then one
  directory per `files` rule (a file rule gives its parent, `$HOME` is the
  session's; a file directly under `/` is refused, `/` is never
  preopened), within the spawn limits (8 paths, 1 KiB). A rule whose path
  is not there, or a `$HOME` rule with no home in the session, is left out
  and said (`INIT:LAUNCH:PREOPEN:MISSING`), so such an app starts with
  less; rules that cannot be made into preopens refuse the launch
  (`INIT:LAUNCH:PREOPENS:FAIL`). A rule's `read:`/`write:` is not carried:
  under a preopen the child may do what its identity and label allow, and
  an app that calls `lazyos.syscall` names absolute paths natively anyway,
  so preopens scope WASI's path calls and confine nothing. The
  Linux personality's synthetic `/proc` counts as there. Nothing is
  preopened at `/`, and the child opens each as itself, under its label:
  a preopen grants nothing its identity does not hold. Docs declares
  `read:/docs` and Settings `read:/proc/version` (consent only on the PC,
  as before). The row keeps the list, so a restart gets the same (a
  directory created after the launch is reached from the next `Launch`).
  The missing line gives a count, not the paths: `init` looks with its own
  privileges, and a path would tell a package what its identity cannot
  see.
- **Launched as on the PC.** `init` no longer starts an app itself: once
  `pkgd`'s pass is `done` it starts `messengerctl launch-core` as `user`
  (`INIT:WASI:LAUNCHER:PASS`), which lists the installed core apps and asks
  `init.Launch` for each over Messenger, the call the Start menu makes. The
  launch authorizes the caller, stamps the package's label
  (`PKGD:LAUNCH:LABEL`) and passes the preopens; the launcher reports each
  (`MSGCTL:LAUNCH:CORE:PASS app= pid=`) and a total
  (`MSGCTL:LAUNCH:CORE:DONE launched= failed=`). It stands in for the shell
  until WA3b brings LazyShell to the page. The page's volume turns the
  label trace on (`LAZYOS_LABEL_TRACE=1`), so a call a package's label
  refuses prints `LABEL:DENY`.
- **The browser harness runs the core apps.** `browser_judge.py` waits for
  the launcher, each app's `INIT:LAUNCH:PASS`, label and `UP`, and its
  memory line, and fails on `LABEL:DENY`, a preopen missing or refused, a
  failed launch or a failed provisioning. `inputd` takes the pointer only
  once the launcher runs, so the demo window is clicked last: its title
  bar raises it over the apps, then the click and the keys reach it as
  before, and the canvas equals the framebuffer at every shot. `lrplay`
  reports `UP` and its memory at its first frame like an xui app.

Measured (debug-profile kernel; apps release, `opt-level = "z"`, fat LTO,
stripped; start is from the launcher's spawn line to the app's `UP`, as
the driver saw both, the launches being one after the other):

| App | Module | Package | Start (Chrome, Firefox) | Memory at first frame |
|---|---|---|---|---|
| Calculator | 2,704,900 B | 1,051,426 B | 194 ms, 118 ms | 63 pages (3.9 MiB) |
| Docs | 3,559,021 B | 1,447,104 B | 325 ms, 242 ms | 274 pages (17.1 MiB) |
| Paint | 3,969,200 B | 1,621,322 B | 489 ms, 489 ms | 232 pages (14.5 MiB) |
| Picture Viewer (`lrplay`) | 6,235,700 B | 2,687,871 B | 958 ms, 665 ms | 960 pages (60.0 MiB) |
| Settings | 3,099,777 B | 1,198,918 B | 1094 ms, 940 ms | 190 pages (11.9 MiB) |

`pkgd` installed the five in 40 to 150 ms each (4 to 15 ticks; Picture
Viewer, with its wallpapers, the longest), leaving 13.4 MB of the volume
free. Picture Viewer opens a 2560x1440 JPEG at start; its 60 MiB is not
broken down here.

Left:

1. **WA3b** (done, "What WA3b changed"): the greeter, the session shell
   and a scripted login; the launcher above is deleted, LazyShell's menu
   launches the apps.
2. The rest of WA4b2's list: process spawning from an app (the IDE's
   player, the Playground, the explorer's opener), the modes a WASI
   program cannot set, Files' copies and moves.
3. A file handed to an app at launch (open with) gets no preopen, so on
   `wasm32` Docs or Picture Viewer cannot open a file they are given
   outside their rules.
4. Paint and Picture Viewer declare no `files`, so on `wasm32` their Open
   and Save dialogs reach only their own install directory, not `$HOME`.
   Giving them `$HOME` rules is a manifest change to make with the x86
   consent text in view (a core package's rules show nowhere today, but a
   new rule should be read before it lands).
5. Settings' version is read through the `/proc` preopen; no harness
   step opens its About page, so the text itself is not judged.
6. The demo window is raised by a click on its title bar at a fixed
   point: the compositor's grid places it before any app.

## What WA3b changed

WA3b gives the page a desktop's session: it boots to the login screen,
the harness logs in with a wrong password and then the right one, and the
apps are launched from LazyShell's Start menu. The programs and the flow
are the PC's (`docs/agents/build-and-run.md`, "Login and the session
user").

- **The page's kernel is a desktop's.** `browser.py` builds it with
  `LAZYOS_DESKTOP=1` (the services and `xuid`, no `xdemo` or `dragdemo`),
  and the page's volume (`wasm-volume --display <packages> <apps>`) adds
  `logind`, and the login screen (`xui-greeter`) and LazyShell
  (`xui-shell`) built for WASI by `apps.py --page`, at `fhs::bin::GREETER`
  and `fhs::bin::LAZYSHELL`. `xdemo` is no longer on it.
- **Logins on this kernel are graphical.** Without `sys/session/mode`,
  `logind` picks the graphical login on `wasm32` as on a desktop image:
  the console login would start the passwd shell, BusyBox, an x86-64
  Linux program the page's Linux personality (WASI modules only) cannot
  run. So `logind` has `init` launch the greeter as `_greeter`, takes its
  `Login`, checks the password through `accountsd`, and has `init` launch
  LazyShell into the new session as `user` with no capability; `init`
  stops the greeter. Nothing about the flow is specific to the page.
- **A built-in program's preopens come from its row.** LazyShell is no
  package, so `init`'s registry row names its directories
  (`AppSpec::dirs`): the session's home (its Desktop folder, which it
  seeds), `/apps` (the launchers' icons), `/system/share` (the wallpaper)
  and `/system/etc` (the account view, the UI probe's marker).
  `pkgstore::preopens::fixed` checks them as a package's are checked: a
  directory not there is left out and counted
  (`INIT:LAUNCH:PREOPEN:MISSING`), the root or a path out of normal form
  refuses the launch, and so does a list past the spawn limits. The greeter
  names none: it only calls `logind`. `init`'s self-test refuses a row
  naming `/` or a row other than the shell naming any. On the PC the field
  is not read.
- **`messengerctl launch-core` is deleted**, with `init`'s start of it:
  the Start menu launches the apps through the same `init.Launch`, with
  each package's label and preopens.
- **The harness clicks by name.** `host/pointer.mjs` resolves a step's
  `{window, widget?}`, `{menu}` or `{target}` (with an offset) from the
  guest's `UI:RECT`/`UI:WIDGET` lines, as `session_pointer.py` does for the
  QEMU sessions; `click_at` and `move_to` wait for the name, and `until`
  with `retries` clicks again while no new line says the click took. The
  wasm programs are built with the compositor's probe lines
  (`LAZYOS_UI_PROBE=1` in `programs.py`, harmless to the services boot,
  which runs no compositor), and the page's volume writes the marker and
  puts `ui` in the trace mask. The keys a step types are followed by a
  pause before the next click: in the first runs a click reached the guest
  before the last key, and the login it pressed never came.
- **The script and the judge** (`browser_judge.py`): the greeter's name,
  `wrong`, Log in (`LOGIN:DENIED:PASS ... reason=bad-secret`,
  `GREETER:LOGIN:FAIL ... errno=13`), then `lazy` (`GREETER:LOGIN:PASS`,
  `LOGIN:OK:PASS`, `LOGIN:GRAPHICAL:PASS`), refused before accepted;
  LazyShell's preopens, `SHELL:UP:PASS`, its desktop and menu, the greeter
  stopped; then, from the Start menu, each core package (category, then
  row): its submenu, launch, label, preopens, `UP` and memory. The
  click on the name field must reach `inputd` at the pixel named (the
  window's centre plus the offset), pressed then released, and each key
  typed into the login screen must reach `inputd`'s trace unnamed (below).
  Fatal besides the old stops: `LABEL:DENY`, a missing or
  refused preopen, a session that could not start (`spawn-failed`,
  `LOGIN:GRAPHICAL:FAIL`), any automatic login, a greeter build or setup
  line, any `SHELL:...:FAIL`, and a core app that failed to start or kept
  failing (LazyShell's `SHELL:FAILURE app=os.lazy...`). Five shots, each compared
  with the framebuffer and passed through `pngstats.py`: the login screen,
  the wrong password typed, the refusal (at least 2% of the band under
  the Log in button, where the message is drawn, changed from the shot
  before: the cleared field and the pointer on the button change the
  window whatever the answer; the message changes about 4%), the desktop
  (the login window and the taskbar band each at least half changed) and the five apps (no one
  colour over 60%).
- **No key typed into a password program is traced.** The page's `init`
  is an evidence boot, so `inputd` runs with `trace=1`, and it printed
  every key as `INPUTD:KEY code= sym=` and `INPUTD:TEXT u+`, the password
  too. Now `inputd` notes the sessions opened by a program that takes
  passwords, known by the uid the kernel stamped on its `Open` (`_greeter`,
  `_elev`; `inputd/secret.rs`), and while one has the keyboard its lines
  keep the key's state, tick and sequence number but not the key:
  `INPUTD:KEY secret down t= seq=`, `INPUTD:TEXT secret`. The keys are
  delivered as before. The judge requires one `INPUTD:TEXT secret` per
  character typed into the login screen (13) and fails on any `u+` or
  `sym=` of a password's character; its self-test has both. Other
  sessions' lines are unchanged, and a desktop image runs `inputd` without
  the trace.

Measured (debug-profile kernel; apps release, `opt-level = "z"`, fat LTO,
stripped; times as the driver saw the lines, from the page's opening and
from the start of the click):

| What | Chrome 159 | Firefox 163 |
|---|---|---|
| Page opened to `GREETER:UP:PASS` (the login screen drawn) | 1,005 to 1,231 ms | 1,200 to 1,712 ms |
| Log in clicked to the login accepted (`GREETER:LOGIN:PASS`) | 37 to 53 ms | 51 to 69 ms |
| Log in clicked to `SHELL:UP:PASS` (the desktop drawn) | 142 to 178 ms | 159 to 173 ms |
| Menu row clicked to the app's `UP`: Calculator, Docs, Paint, Picture Viewer, Settings | 118 to 127, 155 to 206, 174 to 235, 345 to 431, 356 to 419 ms | 110 to 144, 156 to 188, 185 to 222, 344 to 416, 333 to 406 ms |

| Program | Module (routed by the loader) | Memory at first frame |
|---|---|---|
| Login screen (`xui-greeter`) | 2,710,469 B (2,608,606 B, 44 sites, 1 grow) | 67 pages (4.2 MiB) |
| LazyShell (`xui-shell`) | 3,286,432 B (3,144,057 B, 88 sites, 1 grow) | 344 pages (21.5 MiB) |
| `logind` (native) | 188,496 B | |

The apps' memory is WA4c's (3.9 to 60 MiB). Merged with #1094, a WASI
program's uid is charged its routed module and its memory as it grows,
not its declared maximum ("Merged with the review"), so LazyShell and the
five apps, all `user` and each declaring a 256 MiB maximum, start together
under the page's default quota (`quota_user_memory=343M`): charged, at
each one's first frame, its memory plus its routed module (what
`image::load_module` and `append` charge, summed from the `WASM:MEM` and
`PROC:WASM:WAITS` lines; the kernel prints no per-uid total), LazyShell
24.5 MiB, Calculator 6.4, Docs 20.4, Paint 18.1, Picture Viewer 65.7 and
Settings 14.7, about 150 MiB in all (the login screen 6.7 MiB). With the
declared maximum charged, as #1094 alone had it, the second would have
been refused.

Left:

1. The console login of an evidence boot (the session with no surface) is still traced in full, its password included: its session
   carries the shell's typed commands the input harnesses read, so it
   needs the console's own notion of a password prompt.
2. LazyShell seeds its Desktop folder with the PC's launchers (Files,
   Terminal, Editor, System Monitor), which the page does not ship; only
   Settings and Paint resolve. The menu lists only what is installed.
3. The desktop's other services are not on the page's volume (`timed`,
   `elevd`, `healthd`, `clipboardd`, `sysmond`: `init` gives each up after
   five tries); so no elevation prompt, no clipboard and no clock zone.
4. Logging out, a second login and the first-boot setup are not driven in
   the page (they run on the PC, `login_logout.json`,
   `accounts_setup.json`).
5. What a browser cannot have stays out: the console login and the
   Terminal (a pty, a Linux-personality shell with fork).

## What WA5 measured

WA5 measures the page against `/try/`, the x86-64 image under QEMU on
WebAssembly, and decides what `/try/` serves. The table, the method and
the decision are in [`../perf/wasm-vs-try.md`](../perf/wasm-vs-try.md);
this section is the as-built part.

- **`tools/wasm/perf.py`** runs the browser harness's script
  (`browser_judge.SCRIPT`, judged in full) several times per browser, with
  the measures where the judge does not look (`perf_stats.script`). It
  samples memory at the login screen, the desktop and with the five apps
  up. After the last judged shot it drags Settings by its title bar and
  then samples again; a shot after the drag (`dragged.png`) is compared with
  the framebuffer but not judged. It waits for a quiet host before each run
  (8 GB free, no QEMU and no other headless browser).
- **The drag** (`host/drag.mjs`) is the left button down on the
  `UI:RECT name=title:<window>` line's point, `frames` moves `interval` ms
  apart along a back-and-forth path, then the button up. The drivers gained
  `down`, `drag` and `up` (`cdp.mjs`, `bidi.mjs`; BiDi keeps the button's
  state from one action list to the next).
- **The page's window** (`web/perf.mjs`): `begin()` opens a window that
  keeps every canvas draw and every answered input until `end()` (capped at
  100,000), and `end()` returns the draws' end times, their costs, the
  wake-to-draw and input-to-next-draw times and the counts. The screen
  hands each draw to it (`onDrawn`), and the runner hands the page a count
  of its Workers (`runKernel`'s `onCounts`, `window.lazyos.workers()`).
- **Memory** (`host/memory.mjs`) is the operating system's figure: every
  process of the browser the harness started (its tree, and whatever names
  its profile), with private resident and committed bytes. It reads
  Windows' raw performance counters (and checks every process of the tree
  was counted, leaving out a "child" older than its parent, since Windows
  reuses a dead parent's id), or `/proc/<pid>/smaps_rollup` on Linux. Chrome's
  `performance.measureUserAgentSpecificMemory()` was tried and dropped: a
  headless Chrome did not answer it within 60 s (it waits for a garbage
  collection).
- **The bundle**: `perf.py` sizes the kernel with and without its custom
  sections, the volume, and the page with every module it loads (followed
  from `page.mjs`'s imports and Worker scripts), raw, gzip and brotli.
  `--stripped` runs the kernel without its custom sections. It passes the
  gate in both browsers, so a host can serve 4.9 MB of kernel instead of
  25.6 MB.
- `test_perf_stats.py` (in `wasm.yml`), `host/drag.test.mjs` and
  `web/perf.test.mjs` test the new parts. No kernel, program or app code
  changed.

Measured (five runs in Chrome 159, seven in Firefox 163, headless, on
an Intel Core Ultra 7 270K Plus; ranges over the runs; a drag of 750 moves
16 ms apart):

| What | Chrome 159 | Firefox 163 |
|---|---|---|
| The bundle, compressed (kernel stripped, volume, page) | 10,305,995 B brotli, 12,685,426 B gzip | (the same) |
| Page opened to the login screen | 1,053 to 1,140 ms | 1,114 to 1,267 ms |
| Log in clicked to the desktop | 163 to 168 ms | 155 to 169 ms |
| Menu row to `UP`: Calculator, Docs, Paint, Picture Viewer, Settings | 124 to 140, 182 to 206, 228 to 242, 429 to 446, 351 to 410 ms | 115 to 130, 158 to 183, 204 to 220, 397 to 428, 350 to 396 ms |
| Drag: compositor repaints per 5 s at 62.5 moves a second | 306 to 312 (compose 1.77 to 1.84 ms, present 0.61 to 0.74 ms each) | 307 to 314 (1.63 to 1.68 ms, 0.66 to 0.79 ms) |
| Drag: input to the next canvas draw, p50 / p95 / max | 9.1 to 9.6 / 10.2 to 10.4 / 12.3 to 21.2 ms | 6.2 to 6.7 / 9.3 to 10.3 / 13.2 to 34.2 ms |
| Browser memory, private resident: login screen, desktop, five apps | 572 to 590, 627 to 674, 858 to 926 MiB | 952 to 1,010, 844 to 860, 1,294 to 1,331 MiB |
| Browser memory, committed, five apps | 2,007 to 2,080 MiB | 2,576 to 2,612 MiB |
| The page's Workers with five apps | 24 (79 threads started) | 24 |

| Program | Module | Package | Memory at first frame | `UP` after its click |
|---|---:|---:|---:|---|
| Calculator (`xui-calc`) | 2,704,900 B | 1,051,433 B | 3.9 MiB | 115 to 140 ms |
| Docs (`xui-docs`) | 3,559,021 B | 1,447,084 B | 17.1 MiB | 158 to 206 ms |
| Paint (`xui-paint`) | 3,969,184 B | 1,621,315 B | 14.5 MiB | 204 to 242 ms |
| Picture Viewer (`lrplay`) | 6,235,929 B | 2,687,748 B | 60.0 MiB | 397 to 446 ms |
| Settings (`xui-settings`) | 3,099,777 B | 1,198,907 B | 11.9 MiB | 350 to 410 ms |

Opening the five took Chrome's resident memory up by about 227 MiB
(medians): their 107 MiB of memory, plus about 24 MiB per app for its
Worker, its compiled module and its copies. In Firefox the rise was about
466 MiB, about 72 MiB per app beyond its memory.
**`/try/` with the same harness.** `tools/wasm/try_perf.py` measures the
QEMU bundle on its pinned release asset, unpacked and served from
127.0.0.1 by `host/bundle_server.mjs` (COOP/COEP, no-store, the `.gz`
files sent with `Content-Encoding: gzip`, nothing outside the bundle's
directory). `host/try_page.mjs` drives the page over the same CDP and
BiDi drivers: a script loaded before the page keeps its xterm.js terminal
(`host/serial_lines.mjs`) and the driver reads the newly finished serial
lines every 100 ms; the pointer is pushed into a corner, then moved in
pixels through the page's input ring; it launches four apps from the
Start menu (its menu has no Picture Viewer), drags Settings with
`drag.mjs`'s path and samples memory with `memory.mjs`. The image prints
no `UI:RECT`, so the drag check reads the title bar's colour in the shots.
`test_try_perf.py` (in `wasm.yml`), `host/serial_lines.test.mjs` and
`host/bundle_server.test.mjs` test it. Measured (five runs in Chrome 159,
three in Firefox 163):

| What | Chrome 159 | Firefox 163 |
|---|---|---|
| The bundle, served (gzip) | 106,049,687 B (release asset 105,144,984 B) | (the same) |
| Page opened to the desktop (`SHELL:UP:PASS`) | 20.6 to 32.5 s (median 32.2 s) | 34.1 to 41.7 s |
| Menu row to `UP`: Calculator, Docs, Paint, Settings | 3.7 to 5.1, 9.4 to 10.0, 10.9 to 11.4, 24.1 to 26.4 s | 5.6 to 7.3 s, then out of memory during Docs |
| Drag: compositor repaints per 5 s at 62.5 moves a second | 35 to 39 (compose 81 to 83 ms, present 39 to 51 ms each) | not reached |
| Browser memory, private resident: desktop, four apps | 1,879 to 1,899, 2,218 to 2,232 MiB | 2,385 to 2,394 MiB, not reached |
| Browser memory, committed: desktop, four apps | 3,108 to 3,160, 3,444 to 3,458 MiB | 4,548 to 4,601 MiB, not reached |

In Firefox the emulator's code generator failed with "out of memory"
while the second app started, in all three runs.

Left:

1. `/try/` in Firefox: the emulator's out-of-memory failure at the second
   app.
2. Publishing the native page: a build with trimmed paths, a COOP/COEP
   service worker for Pages, and `pages.yml` (the decision's next steps in
   the WA5 page). Nothing on the live site changed.
3. Frame pacing in a visible tab: headless browsers draw the canvas
   unpaced (72 to 123 draws a second here), so the page's frame times do
   not say what a display shows. Safari is still untested.
4. A login race in LazyShell: it sets the taskbar geometry of the login
   window `xuid` has just reaped and reports the `ENOENT` as
   `SHELL:ICONGEOM:FAIL`, which the judge treats as fatal (3 of 10 earlier
   Firefox runs, none of Chrome's).
5. The page's gaps listed under WA3b, WA4b2 and WA4c stand: no Terminal or
   fork, five apps, no network, missing desktop services, nothing
   persists across a reload.

## Perf baseline

The row `arch A0 ground` in [`../perf/history.md`](../perf/history.md) is the
reference the **perf** stages (A1, A3, A4, A7) compare against. It was taken
under WHPX on a fresh OS volume while other builds were running on the host,
so its interrupt and input latencies are higher than a quiet machine gives;
take a fresh row on both sides, on a quiet host, before judging a stage
against it. A0 itself was not A/B-measured against its parent: it changes
where code lives, not what runs.
