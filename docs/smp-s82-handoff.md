# SMP S8.2: the bring-up record

Status: **finished.** S8.1 (per-CPU areas, `swapgs` at every ring 3
boundary) and S8.2 (AP bring-up, IPIs, TLB shootdown) are on `main`, and the
entry lock and the APs' scheduling followed (S8.3a-d, S8.4a). The as-built
description is [`architecture/smp.md`](architecture/smp.md); the plan is
[`smp-plan.md`](smp-plan.md); the per-CPU inventory is
[`architecture/smp-audit.md`](architecture/smp-audit.md). This page keeps only
the lessons of the bring-up that a future port (another architecture, another
trampoline) can trip over again.

## Bring-up traps

Each of these was a separate bug found from QEMU's `-d int,cpu_reset` log:

1. **xAPIC ICR destination.** The APIC id belongs in `ICR_HI` bits 24..32. In
   bits 0..8 every INIT targets APIC 0 and resets the boot CPU (it looks like a
   triple fault: the BSP restarting firmware).
2. **`retf` under `.code16`.** LLVM's integrated assembler emits `66 CB` (a
   32-bit far return), which pops two dwords; write `.byte 0xCB`. Operands of
   the 32-bit `retf` are pushed offset first, CS on top.
3. **Long mode ignores DS's base.** The 64-bit stub must address the mailbox
   absolutely (`[0x8F..]`), not through the real-mode `ds`.
4. **`EFER.NXE` must be on before paging is enabled** (the kernel half's NX
   bits are reserved otherwise: `#PF` on the first push).
5. **Stack alignment** at the jump into `ap_entry` (`and rsp, -16; call`),
   or the compiler's aligned slots fault (`fxsave64` `#GP`).
6. **The AP's area** needs its `self_ptr` and index before the SIPI, and
   `ap_entry` must load its own GDT, TSS and IDT (the selector loads zero the
   GS base, so set it after).
7. **Idempotence.** Never INIT an APIC id that is already online; park (INIT)
   an AP that timed out so its area can be reused. Wait the SDM's 10 ms between
   INIT and SIPI.
8. **AP control state.** INIT leaves the caches off (`CR0.CD/NW`; TCG hides
   it); the local APIC must be put in the BSP's mode (xAPIC or x2APIC); only
   MADT entries with the *enabled* flag are startable.

## The `%gs` rule

Ring 3 can load any DPL-3 selector into `%gs` (base 0), so a kernel that
trusts `gs:` at entry can be made to write to user addresses and load RSP from
them. `arch/gsgate.rs` holds the `swapgs` discipline: maskable interrupts and
`int` gates swap on a ring-3 `CS`, exceptions and NMI take a paranoid entry,
`syscall` swaps first and right before `sysretq`/`iretq`, `cli` precedes every
exit `swapgs`, and the NMI has its own IST stack. **A new ring-3-reachable
vector must use `irq_gate!`/`paranoid_gate!`, and `CR4.FSGSBASE` must stay
off.**
