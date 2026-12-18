# Arch, CPU tables & syscall gates

**What it is.** x86_64 bring-up and the two ring-3 entry gates: the native
`int 0x80` gate and the Linux `syscall`/`sysret` gate.

**Layout.** `kernel/src/arch/mod.rs` is a facade: it builds one CPU backend,
picked by the target, and re-exports its modules, so nothing outside the
backend writes `crate::arch::x86_64::..`. The one real backend is
`kernel/src/arch/x86_64/`; every other target builds `kernel/src/arch/null/`
(and `platform/null/`), which has every seam and nothing behind it, so
`python tools/arch/check_targets.py` (CI) can type-check the neutral kernel
for `aarch64-unknown-none` and `wasm32-unknown-unknown`. Neutral code reaches the CPU only through the
seams of [portability.md](portability.md) (`arch::irq`, `arch::time`,
`arch::cpu`, `arch::smp`, `arch::trap` (with the syscall gate,
`arch::trap::syscall`), `arch::exec`, `arch::fpu`, `arch::tls`,
`arch::psabi`, `arch::timer`, the address space under `mem` and
`arch::aspace`), never through an x86 instruction or a backend module such
as `arch::lapic`. The backend's other modules are still reachable as
`crate::arch::<module>` from the backend and from `kernel/src/tests/x86_64/`;
the leak lint's `facade` rule fails any other use, and since A9 a
neutral file that needs one does not build for another target. Since A6 the timers (`arch::timer`), the PAT
(`arch::aspace::write_combine`) and the clock reading of the perf build
(`arch::cpu::clock_interval`) have theirs; since A7 the CPUs do
(`arch::smp`: count, start, IPIs, stop; its x86 mechanism is the backend's
`arch::mp`, with `percpu`, `nmi`, `gdt` and `lapic` behind it), the
`syscall` gate is `arch::trap::syscall` and `pagewalk` reads the
backend's own walk. The fault probes only the suite uses (`fault`,
`fault_report`, `fault_storm`, `probe`) need no seam: since A9 the cases
that use them are in `kernel/src/tests/x86_64/`. The board around the CPU has the
same shape: `kernel/src/platform/mod.rs` re-exports
`kernel/src/platform/pc/`, whose seams are `platform::irq` (the interrupt
controller), `platform::pio` (port I/O), `platform::bus` (PCI
configuration), `platform::power` (reset and power-off),
`platform::handoff` (the boot loader's hand-off) and the free functions
`init`, `wall_clock`, `window_poll` and `tick_poll`; the chips behind them
(the 8259, the 8254, the CMOS clock, the 16550, the ACPI tables and
reference clocks) are `crate::platform::pic` and so on. What still names
x86-64 outside those two directories is counted by
`tools/arch/check_leaks.py` ([portability.md](portability.md)).

**Key files**

| Path | Role |
|---|---|
| `kernel/src/arch/mod.rs`, `kernel/src/platform/mod.rs` | The facades (above) |
| `kernel/src/arch/x86_64/mod.rs` | `init()` order: `cpu` -> `gdt` -> `idt::init_hardware` -> `linux`; `main.rs`'s `init_hardware` then runs `platform::init` (the i8042 and the PS/2 mouse) and `arch::cpu::report_clock` (`HW:CPU:CLOCK`), for a normal boot and the test kernel alike |
| `kernel/src/platform/pc/handoff.rs` | S12: the bootloader's config and entry point; `BootInfo` becomes a `Handoff` (memory map, framebuffer, ACPI RSDP, UEFI or BIOS, ramdisk, physical offset) before `kernel_main` runs |
| `kernel/src/platform/pc/irq.rs` | S10: the interrupt controller as the kernel sees it (mask, EOI, spurious lines, the MSI message), over `irqchip`, `pic` and `lapic` |
| `kernel/src/platform/pc/pio.rs`, `platform/pc/bus/` | S11: port I/O (`AVAILABLE`, `inb`..`outl`, `insw_bytes`); PCI configuration (`cfg_read`/`cfg_write`: mechanism 1 below 0x100, ECAM from the MCFG above) |
| `kernel/src/platform/pc/power.rs`, `acpi_sleep.rs` | Reset (the 8042, then a triple fault) and power-off (ACPI S5 from the FADT and `\_S5`, then QEMU's ports, then a halt) |
| `kernel/src/arch/x86_64/timer.rs` | The timer seam: `program_deadline`, `end_of_tick`, `stale_tick`, `set_local_tick`, `tick_held`/`set_tick_held` (the tick's line at the interrupt controller) |
| `kernel/src/arch/x86_64/aspace/pat.rs` | PAT entry 7 as write-combining for the framebuffer (`write_combine`, `this_cpu` at AP start), `wbinvd` after a memory-type change |
| `kernel/src/arch/x86_64/gdt.rs` | GDT, TSS, ring-3 selectors, kernel stack / IST |
| `kernel/src/arch/x86_64/idt.rs` | IDT, exception handlers, IRQs, page-fault dispatch, `TICKS` |
| `kernel/src/platform/pc/pic.rs` | 8259 remap (IRQ 0-15 -> vectors 32-47), PIT at 100 Hz; line 0 masks whichever source is the tick |
| `kernel/src/arch/x86_64/irqchip.rs`, `arch/x86_64/ioapic.rs` | The legacy lines on the 8259 or, by default, the I/O APIC (issue #616): mask, EOI, spurious check ([interrupts.md](interrupts.md)) |
| `kernel/src/arch/x86_64/msi_stubs.rs` | IDT stubs for the MSI vectors `0x40..0x60` (`dev::msi`) |
| `kernel/src/arch/x86_64/tick_source.rs` | tick source choice: PIT unless it is frozen or its IRQ0 never arrives (or `LAZYOS_TIMER=lapic`), then the local APIC timer; prints `HW:TIMER:<pit\|lapic> <source> <hz>` |
| `kernel/src/arch/x86_64/event_timer.rs` | deadline timer (P2): the next sub-tick task deadline (`task::timerq`) on vector `0x31`; with the PIT as the tick, the APIC timer one-shot; with the APIC as the tick, through `tick_timer`; none with `LAZYOS_EVENT_TIMER=0` |
| `kernel/src/arch/x86_64/tick_timer.rs` | the boot CPU's APIC timer as tick and deadline timer at once: armed for `min(next tick boundary, next deadline)` in TSC-deadline mode (CPUID.01H:ECX[24], an invariant TSC, no microcode erratum as Linux lists them) or one-shot; the boundary on the tick vector `0x30`, the deadline on `0x31` |
| `kernel/src/arch/x86_64/timer_cal.rs` | pure decisions: PIT verdict, CPUID 0x15 crystal, APIC count |
| `kernel/src/arch/x86_64/lapic.rs` | local APIC (x2APIC MSRs or uncached xAPIC MMIO), virtual wire (LINT0 ExtINT, LINT1 NMI), timer modes (periodic, one-shot, TSC-deadline) |
| `kernel/src/platform/pc/refclock.rs` | ACPI PM timer and HPET as reference clocks |
| `kernel/src/platform/pc/pit.rs` | The 8254 as boot evidence: the channel-0 probe (does it count, does IRQ0 arrive) and the channel-2 window the APIC timer is calibrated against |
| `kernel/src/platform/pc/rtc.rs`, `raw_serial.rs` | The CMOS clock; a lock-free 16550 writer for NMI and panic paths |
| `kernel/src/platform/pc/acpi_tables.rs` | `libs/acpi` over the physical map: RSDP -> XSDT/RSDT -> FADT, MADT, HPET, MCFG, DSDT (`HW:ACPI:` line) |
| `kernel/src/arch/x86_64/cpu.rs` | S3: `cpu::local()`, `cpu::id()`, `cpu::area(i)` over the per-CPU areas of `percpu.rs`; FPU/SSE enable (clear `CR0.EM`, set `CR4.OSFXSR`), and AVX state when the CPU has it (`CR4.OSXSAVE`, `XCR0`; below) |
| `kernel/src/arch/x86_64/fpu.rs` | S7: per-task register areas (`FpState`) and the `XSAVE`/`FXSAVE` calls; the scheduler reaches them through `exec::save_user_state`/`load_user_state`, signal frames through `arch::fpu` |
| `kernel/src/arch/x86_64/trap/` | S7: `TrapFrame` (the saved frame of every gate, its layout private), `UserContext` (a user register set), `sanitize_flags`, and the native `int 0x80` stub (`native.rs`) |
| `kernel/src/arch/x86_64/exec/` | S7: first frames (`new_context`, `new_thread_context`, `new_kernel_context`), the timer/yield stubs and `schedule_gate` (`switch.rs`), `switch`, `resume`, and the per-task CPU state the scheduler swaps (`save_user_state`, `load_user_state`, `set_kernel_stack`) |
| `kernel/src/arch/x86_64/segs.rs`, `tls.rs` | S7: the user's `%fs`/`%gs` selectors per task; the thread pointer (`tls::set`, `IA32_FS_BASE`) |
| `kernel/src/arch/x86_64/msr.rs` | `IA32_EFER/STAR/LSTAR/FMASK/FS_BASE` read/write wrappers |
| `kernel/src/arch/x86_64/trap/syscall/` | S7, the `syscall` gate: `entry.rs` is `linux_syscall_entry` and its MSRs; `mod.rs` reads and rewrites the in-progress syscall's frame on the task's kernel stack as a `UserContext` (`context`, `set_context`, `user_sp`, `set_entry`) |
| `kernel/src/process/gate.rs` | The native dispatcher (`dispatch(&TrapFrame)`): entry and exit work and the routing table |
| `kernel/src/latency/window.rs` | Interrupt windows: bounded interrupts-off stretches inside syscalls |
| `kernel/src/latency/irqoff.rs` | Worst interrupts-off stretch per syscall, `IRQOFF:MAX` reports |
| `kernel/src/arch/x86_64/time.rs` | S2: the cycle counter (`time::cycles`, the TSC), its calibration, tick catch-up, `missed_ticks`, `monotonic_ns` |
| `kernel/src/arch/x86_64/irq.rs` | S1: the interrupt mask (`irq::disable`, `enable`, `enabled`, `without`, `save`/`restore`, `wait`, `take_pending`) |
| `kernel/src/arch/x86_64/window_tick.rs` | The tick inside an interrupt window, which `timer_isr` calls instead of `schedule` |
| `kernel/src/arch/x86_64/hwrand.rs` | S14: `cpu::hw_random` (`RDSEED`, then `RDRAND`) |
| `kernel/src/arch/x86_64/layout.rs` | S5: the x86-64 virtual layout (`PAGE_SIZE`, `USER_TOP`, `SHARED_WINDOW`, `USER_END`, `KERNEL_BASE`, the PML4 indices) and `check_kernel_table`; neutral code reads it as `mem::layout` |
| `kernel/src/arch/x86_64/addr.rs` | S5: conversions between `mem::PhysAddr` and the `x86_64` crate's, for its paging and `CR3` calls |

**FPU, SSE and AVX state** (`cpu.rs`, `arch/x86_64/fpu.rs`, issues #373, #822).
`CPUID` reports AVX whatever the OS did, but a VEX instruction raises `#UD`
until `CR4.OSXSAVE` is set and `XCR0` enables the state, so `cpu::init` does
that when the CPU has `XSAVE` and `AVX` and its `XSAVE` layout is the standard
one (`CPUID.(0DH,2)`: `YMM_Hi128` at offset 576, 256 bytes): `XCR0` = x87 |
SSE | AVX (`0x7`), nothing else. AVX-512, MPX, PKRU and the rest stay off
because nothing saves their state, so `XGETBV` shows user code exactly what
the kernel handles. The boot prints `HW:CPU:fpu xsave_mask=<xcr0> area=<bytes>
mxcsr_mask=<mask>`. Without `XSAVE`/`AVX` (QEMU's default `qemu64` model) the
kernel keeps `FXSAVE` and `OSXSAVE` stays clear, as before.

Each task slot owns one static 64-byte-aligned area of `fpu::AREA_SIZE` = 832
bytes (`FXSAVE` image, `XSAVE` header, `YMM_Hi128`; the static array is 1024
slots, about 850 KiB); only the first 512 are used on an `FXSAVE` CPU. The
scheduler `XSAVE`s the outgoing task into its area and `XRSTOR`s the incoming
one's (plain `XSAVE`, with the full `XCR0` mask: not `XSAVEOPT`/`XSAVEC`, so the
header's reserved words stay zero in every area and a signal frame can carry
the image as is). A new program (`reset`, `execve`) starts from the power-on
image whose `XSTATE_BV` marks x87 and SSE in use, so the upper YMM halves are
initial (zero); `fork` and threads `XSAVE` the creator's live registers into
the child's area. Everything runs with interrupts off, and on an SMP kernel
under the entry lock ([smp.md](smp.md)). Images
that come from user memory (a signal frame at `rt_sigreturn`) go through
`FpState::sanitize` before they reach `XRSTOR`: MXCSR is masked with the CPU's
own `MXCSR_MASK` (not the image's), `XSTATE_BV` is cut to `XCR0`, and the
compaction bit and reserved header words are cleared, since any of them would
raise `#GP` in ring 0.

**GDT layout** (`gdt.rs:39`) - order matters for `sysret`, which loads
`CS = base+16`, `SS = base+8`:

| Selector | Descriptor |
|---|---|
| `0x08` | kernel code |
| `0x10` | kernel data |
| `0x18` | user data |
| `0x20` | user code |
| next | TSS (kernel stack for ring transitions) |

- TSS `privilege_stack_table[0]` is updated per task by
  `gdt::set_kernel_stack` from the scheduler; IST index 0 is the double-fault
  stack (`DOUBLE_FAULT_IST`).

**IDT** (`idt.rs:16`) - vectors in use:

| Vector | Handler | Notes |
|---|---|---|
| 8 / 13-21 | exception stubs | a ring-3 fault ends only the faulting process (`user_fault`, `arch/x86_64/fault.rs`); a ring-0 fault logs and `halt()`s |
| #PF | `page_fault_isr` (naked) | pushes 15 GP regs; `page_fault_dispatch` tries COW, demand-zero, then `SIGSEGV` |
| 32 | `timer_isr` (naked, `arch/x86_64/exec/switch.rs`) | preemption; bumps `TICKS` |
| 33 | keyboard IRQ | pushes scancodes, `on_key` routing |
| 44 | mouse IRQ | pushes bytes |
| other PIC lines | device-core stubs (`irq_stubs.rs`) | delivered to claimed device lines (issue #240); the same vectors on the I/O APIC |
| `0x40..0x60` | MSI stubs (`msi_stubs.rs`) | one per MSI vector (issue #616); local APIC EOI |
| `0x81` | `yield_isr` (naked, DPL 0, `arch/x86_64/exec/switch.rs`) | voluntary reschedule from `WaitQueue::wait`: no tick, no EOI (issue #338) |
| `0x30` | `timer_isr` again | the local APIC timer when it is the tick; `timer::end_of_tick` sends the APIC EOI instead of the 8259 one and re-arms the boot CPU's one-shot/TSC-deadline tick (`tick_timer`) |
| `0x80` | `syscall_isr` (DPL 3) | native syscalls; saves `rdi/rsi/rdx/r8/r9/r10/rax` |
| `0xFF` | APIC spurious | no EOI |

**MSRs** (`arch/x86_64/trap/syscall/entry.rs`): `STAR` encodes `CS=0x08/SS=0x10` on entry and
`CS=0x20/SS=0x18` on return; `LSTAR` = `linux_syscall_entry`; `FMASK` clears
IF/TF/DF; `EFER.SCE` enables the instructions. `IA32_FS_BASE` carries the
per-task thread pointer, restored on every context switch.

**Linux entry decisions** (module docs `arch/x86_64/trap/syscall/`)

- `syscall` does not switch stacks, so the stub moves to the task's kernel stack
  (the per-CPU `syscall.stack`, updated alongside TSS `RSP0`) and pushes user `rsp/rflags/rip`
  plus all callee-saved user registers.
- `swapgs` first and right before `sysretq`/`iretq` (`arch/x86_64/gsgate.rs`): the
  GS base in ring 0 is the CPU's per-CPU area, never per-task state (tasks
  block inside syscalls and resume elsewhere), and ring 3's own GS base —
  which it can zero by loading a selector — is never trusted.
- `set_entry` (`execve`) and `set_context` (signal delivery and
  `rt_sigreturn`) rewrite the return path.
- `context` and `user_sp` read the task's own kernel-stack frame, so a
  blocked task cannot observe another task's state. `clone` and `fork`
  build the child's first frame from the same frame, read below the
  creator's own stack top (`context_below`); until A7 they read
  a per-CPU copy the stub also wrote (`EntrySnapshot`), which a sibling's
  syscall on the same CPU could overwrite while the creator was blocked.

**Native entry decisions** (`arch/x86_64/trap/native.rs`, `process/gate.rs`)

- `dispatch(&frame)` sees `frame.syscall_nr()` (`rax`); `0` exits, 1-5 and 7-35 are
  dispatched (6, the old command-line spawn, is retired) (see [processes.md](processes.md), [ipc-fabric.md](ipc-fabric.md),
  [display.md](display.md)); unknown numbers return `u64::MAX`.
- Every user pointer, native or Linux, is validated against the caller's page
  tables before the kernel touches it (`user_ptr::try_*`, backed by
  `ipc::syscalls::access_range`): a kernel address, an unmapped range or a
  read-only page is `-EFAULT`. Native syscalls report it; the Linux shim's
  infallible call sites degrade safely (a read yields zero, a write is dropped)
  and are being converted to `-EFAULT` one by one.

**Interrupt windows** (`kernel/src/latency/`: `window.rs`, `irqoff.rs`)

- Both gates run their syscall with interrupts off. Long kernel loops call
  `latency::window::poll_point()`, which opens a window (`arch::irq::take_pending`,
  on x86-64 `sti; nop; cli`) once a
  tenth of a tick (1 ms) has passed since the last one. On paths that reach
  poll points often enough, a pending interrupt therefore waits about 1 ms
  plus the work between two of them; a stretch without a poll point can last
  longer, and `irqoff` reports it (below). Poll points sit in
  the ext2 library's per-block loops (`BlockIo::pace`), the block drivers'
  waits, each zeroed frame (`alloc_zeroed_frame`), each page mapped or
  unmapped, page-table walks, user copies (64 KiB
  pieces), present blits and serial output.
- A window is safe wherever a poll point is reached, whatever locks the
  syscall holds, because the handlers it admits take only one lock, the
  i8042 FIFO's, which is held solely inside `ps2::service` with interrupts
  off and never across a poll point: IRQ0 goes to `window_tick`
  (`arch/x86_64/window_tick.rs`: count the periods, EOI, collect i8042 bytes) instead of `schedule` (`timer_isr`
  checks `IRQ_WINDOW_OPEN`), IRQ1/IRQ12 only collect bytes, and the other
  lines only latch (`dev::irq`, lock-free). Code holding the FIFO lock must
  never reach a poll point. Nothing switches tasks, so user
  memory a syscall validated stays valid. While a window is open, decoding,
  the device bottom half and deadline expiry are deferred to the syscall's
  return (`task::irqwork::at_syscall_exit`, run when a window opened or
  i8042 bytes were collected on that CPU; decoding on the boot CPU only;
  no expiry while tick line 0 is masked, as in the deadline timer's
  handler), or to an earlier scheduler entry if the syscall parks first. CPU charging
  (`take_uncharged`) and task selection wait for the next scheduler entry
  outside a window: the next ordinary tick, or a voluntary yield.
- Windows open only while an `irqoff` span of the current task is open,
  with interrupts off: inside a syscall, or inside a kernel section
  (`irqoff::kernel_section`: the kernel task's periodic writeback and disk
  statistics, which run with interrupts off). Never in an interrupt handler,
  a `nap`, or before `window::arm()` in `main`. Where a poll point is due
  but no span is open, it only drains what the machine needs drained
  (`platform::window_poll`: on the PC, the i8042 through `ps2::service`).
- Every voluntary switch (`task::switch::yield_now`, and the `YieldMutex`
  park or halt) runs outside the span and gives it back only if one was open
  (`irqoff::paused`), so no span outlives its task's syscall; `exit_cpu`
  ends it for good. `task::preempt_point` does nothing while a window is
  open: an interrupt there stopped code that may hold locks.
- The window's tick is acknowledged like `schedule`'s (`arch::timer::
  end_of_tick`: the 8259 or the local APIC timer; `stale_tick`, a stale
  APIC tick ignored).
- `irqoff` keeps the worst stretch per syscall (native and Linux numbers,
  one slot for kernel sections) and logs each new maximum of 2 ms or more as
  `IRQOFF:MAX abi=<native|linux|kernel> nr=<n> us=<n> over=<n>
  missed_ticks=<n> dropped=<n> from=<file:line> to=<file:line>`:
  the stretch lacking a poll point lies between those two lines. Under a
  hypervisor a stretch also holds any time the host did not run the vCPU;
  for numbers free of host noise, boot under TCG with `-icount
  shift=0,sleep=off` (1 ns per instruction, slower than hardware), e.g.
  `qemu_session.py --accel tcg --extra-arg=-icount
  --extra-arg=shift=0,sleep=off` with the session's timeouts scaled up.
- Tests: `irq_window_suite` (windows shut outside a syscall, ticks through
  windows exactly once, handlers with the task table/console/serial locked,
  per-syscall charging, `nap`, a one-second soak) and
  `bcache_soak_irq_latency_large_writes` (1 MiB writes and fsyncs through a
  cache half that size: no stretch over 2 ms, no missed tick).

**Status.** Working: preemptive demo boot, Linux `syscall` shim, native gate,
page-fault COW/demand-zero/`SIGSEGV`. SMP is built behind `LAZYOS_SMP=1`
(per-CPU areas, AP bring-up, IPIs and TLB shootdown under `arch/x86_64/mp/` and
`arch/x86_64/percpu.rs`, reached through `arch::smp` since A7; as built: [smp.md](smp.md), plan:
[`../smp-plan.md`](../smp-plan.md)); the interrupt-window contract covers the
window-safe IPI handlers too. The backend sits behind the facade but its interface is still x86-64's own:
the seams that make it neutral are in
[`../arch-abstraction-plan.md`](../arch-abstraction-plan.md), and what has
been done is in [portability.md](portability.md). The legacy lines go through the
I/O APIC when the MADT names one (the 8259 and the local APIC's LINT0 are then
masked; `LAZYOS_IRQCHIP=pic` keeps the 8259 in virtual wire), and userspace
drivers take MSI/MSI-X vectors ([interrupts.md](interrupts.md), issue #616).
A PIT tick the local APIC accepted before line 0 was masked is ignored
(`timer::stale_tick`), as for the APIC timer. The CMOS RTC (`platform/pc/rtc.rs`) is
read at boot for the wall clock.
