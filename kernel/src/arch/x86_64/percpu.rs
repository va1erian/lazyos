//! Per-CPU areas, the x86-64 way: where each CPU's state lives and how the
//! running CPU finds its own (docs/smp-plan.md S8.1).
//!
//! An [`Area`] is one CPU's block: the neutral state the rest of the kernel
//! reads ([`crate::percpu::Cpu`], reached through `arch::cpu::{local,
//! area}`) inside the x86-64 one around it — the ring-0 stack a user trap
//! switches to, the `syscall` gate's scratch, the IPI mailboxes, the TSS and
//! the GDT. The block is addressed through `%gs`: the base of `%gs` is the
//! area's own address, and `self_ptr` sits at offset 0, so `current()` is a
//! single `gs:[0]` load.
//!
//! **`swapgs` at every ring 3 boundary** (`arch::gsgate`). In ring 0 the
//! `%gs` base is this CPU's area; in ring 3 `IA32_KERNEL_GS_BASE` holds it,
//! because ring 3 can rewrite its own GS base (loading any DPL-3 selector
//! zeroes it) and nothing may read per-CPU state through a base the user
//! chose. The state is the CPU's, never the task's: a task that blocks in a
//! syscall and resumes on another CPU (S8.3) finds that CPU's area there.
//!
//! **Shared references only.** [`current`] and [`area`] hand out `&'static
//! Area`: the owning CPU, an interrupt handler that re-enters it and (S8.3) a
//! remote waker all hold one at once, so a `&mut` would alias. Every member
//! is an atomic or an `UnsafeCell`; the few that are not atomic (the TSS, the
//! GDT, the captured user context, the stacks) are reached through the raw
//! accessors below, each documenting who may touch it.
//!
//! The areas are one static array of [`MAX_CPUS`]; a CPU is brought online by
//! writing its `self_ptr`, building its GDT/TSS (`gdt::init_cpu`) and
//! pointing its own `IA32_GS_BASE` at the area (BSP in [`init`], the APs in
//! S8.2's `ap_entry`). Before `init`, nothing reads per-CPU state: the boot
//! runs with interrupts off and the scheduler has not started.

mod state;

use core::arch::asm;
use core::cell::UnsafeCell;
use core::mem::offset_of;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use x86_64::structures::gdt::GlobalDescriptorTable;
use x86_64::structures::tss::TaskStateSegment;

use super::linux::EntrySnapshot;
use crate::percpu::{Cpu, WindowState};
pub use state::{IpiState, SyscallEntry};

/// Per-CPU areas that exist (the AP bring-up caps the count here;
/// `limit.cpu_max` clamps below it).
pub const MAX_CPUS: usize = 64;

/// The ring-0 stack sizes (moved here from `arch/gdt.rs`: they are the
/// per-CPU stacks' sizes).
pub const KERNEL_STACK_SIZE: usize = 32 * 1024;
pub const DOUBLE_FAULT_STACK_SIZE: usize = 4 * 1024 * 5;
/// The NMI's own stack (IST 1): an NMI can land where `rsp` is still the
/// user's (between `syscall` and the stack switch, or `pop rsp` and
/// `sysretq`), so it must never run on the interrupted stack. Its top is the
/// landing zone the gate copies the frame out of (`arch::nmi`).
pub const NMI_STACK_SIZE: usize = 4 * 1024 * 4;

/// One CPU's block. `self_ptr` must stay first: the asm and `current()`
/// address the area itself through `gs:[0]`. The neutral state follows it,
/// so the fields the scheduler reads stay where they were before it moved
/// out (the same offsets, the same cache line as `self_ptr`).
#[repr(C)]
pub struct Area {
    /// The area's own address (`gs:[0]`). Written before the CPU runs on it.
    pub self_ptr: AtomicU64,
    /// The APIC ID this area belongs to (filled from the MADT at S8.2).
    apic_id: AtomicU32,
    /// What the rest of the kernel reads (`arch::cpu::local()`).
    pub cpu: Cpu,
    pub syscall: SyscallEntry,
    /// The state an IPI lands on and the bring-up stamps (S8.2): the entry
    /// TSC (the coherence check), the shootdown request and its ack.
    pub ipi: IpiState,
    /// This CPU's TSS: `RSP0` (rewritten at every task switch) and the IST
    /// stacks. Written by `gdt::init_cpu` before the GDT that names it is
    /// loaded, then only by its own CPU ([`set_rsp0`]); the CPU reads it.
    tss: UnsafeCell<MaybeUninit<TaskStateSegment>>,
    /// Written fresh by every `gdt::init_cpu` (zero bytes until then: a
    /// `GlobalDescriptorTable::new()` initializer is not all-zero and would
    /// move the whole array out of `.bss`).
    gdt: UnsafeCell<MaybeUninit<GlobalDescriptorTable>>,
    /// The stacks: memory the CPU uses through `rsp`, never through Rust.
    kernel_stack: UnsafeCell<[u8; KERNEL_STACK_SIZE]>,
    double_fault_stack: UnsafeCell<[u8; DOUBLE_FAULT_STACK_SIZE]>,
    nmi_stack: UnsafeCell<[u8; NMI_STACK_SIZE]>,
}

// SAFETY: every field is an atomic or an `UnsafeCell` whose accessor below
// states who may touch it (its own CPU only, or nobody while it runs), so
// sharing `&Area` between CPUs is sound.
unsafe impl Sync for Area {}

impl Area {
    /// The all-zero area: **every byte of this value is zero**, so the
    /// static array of [`MAX_CPUS`] lands in `.bss` (64 × ~52 KiB would be
    /// 3.3 MiB of image otherwise). The `u64::MAX` sentinels are written by
    /// [`init`] for every area at boot; the TSS by `gdt::init_cpu`.
    // A byte pattern the static initializer copies, never a shared constant.
    #[allow(clippy::declare_interior_mutable_const)]
    const ZERO: Area = Area {
        self_ptr: AtomicU64::new(0),
        apic_id: AtomicU32::new(0),
        cpu: Cpu::ZERO,
        syscall: SyscallEntry::ZERO,
        ipi: IpiState::ZERO,
        // The TSS's reserved fields are private, so a literal is out; the
        // zeroed `MaybeUninit` is plain-data zero bytes and `init_cpu`
        // writes the real `TaskStateSegment::new()` (whose `iomap_base`
        // points past the struct, denying every port bit) before loading it.
        tss: UnsafeCell::new(MaybeUninit::zeroed()),
        gdt: UnsafeCell::new(MaybeUninit::zeroed()),
        kernel_stack: UnsafeCell::new([0; KERNEL_STACK_SIZE]),
        double_fault_stack: UnsafeCell::new([0; DOUBLE_FAULT_STACK_SIZE]),
        nmi_stack: UnsafeCell::new([0; NMI_STACK_SIZE]),
    };

    /// Index in [`AREAS`] (0 on the boot CPU).
    pub fn index(&self) -> u32 {
        self.cpu.index()
    }

    /// The APIC ID this area belongs to.
    pub fn apic_id(&self) -> u32 {
        self.apic_id.load(Ordering::Relaxed)
    }

    /// Record the APIC ID of the AP about to start on this (offline) area.
    pub(super) fn set_apic_id(&self, id: u32) {
        self.apic_id.store(id, Ordering::Relaxed);
    }

    /// The top of the ring-0 stack a user trap switches to at boot (the
    /// AP's first stack too).
    pub fn kernel_stack_top(&self) -> u64 {
        self.kernel_stack.get() as u64 + KERNEL_STACK_SIZE as u64
    }

    /// The tops of the double-fault and NMI IST stacks.
    pub(super) fn double_fault_stack_top(&self) -> u64 {
        self.double_fault_stack.get() as u64 + DOUBLE_FAULT_STACK_SIZE as u64
    }
    pub(super) fn nmi_stack_top(&self) -> u64 {
        self.nmi_stack.get() as u64 + NMI_STACK_SIZE as u64
    }

    /// This area's TSS, raw. Written only by `gdt::init_cpu` (before the CPU
    /// runs on it) and by its own CPU's [`set_rsp0`]; read by the hardware.
    pub(super) fn tss_ptr(&self) -> *mut TaskStateSegment {
        self.tss.get().cast()
    }

    /// This area's GDT slot, raw: only `gdt::init_cpu` writes it.
    pub(super) fn gdt_ptr(&self) -> *mut MaybeUninit<GlobalDescriptorTable> {
        self.gdt.get()
    }

    /// The installed `RSP0` (the suite checks [`set_rsp0`] reached it).
    #[cfg(lazyos_tests)]
    pub fn rsp0(&self) -> u64 {
        // SAFETY: a read of plain data `init_cpu` wrote; the suite calls it
        // on its own CPU's area, whose only writer is that CPU.
        unsafe { (*self.tss_ptr()).privilege_stack_table[0].as_u64() }
    }
}

// The `%gs`-relative offsets the entry asm uses. They are `offset_of!` so the
// struct and the asm cannot drift apart (a mismatch is a boot triple-fault,
// not a wrong value); `tests/x86_64/percpu_suite.rs` asserts the ones the
// asm assumes against the layout, and the entry probe
// (`arch::linux::probe_entry`) runs the real instructions. `UnsafeCell` and
// the atomics are `repr(transparent)`/same-layout, so the offsets are the
// plain fields' ones. `OFF_WINDOW_OPEN` reaches into the neutral state,
// which is `repr(C)` for it.
pub const OFF_SYSCALL_STACK: usize = offset_of!(Area, syscall) + offset_of!(SyscallEntry, stack);
pub const OFF_SAVED_USER_RSP: usize =
    offset_of!(Area, syscall) + offset_of!(SyscallEntry, saved_user_rsp);
pub const OFF_USER_CONTEXT: usize =
    offset_of!(Area, syscall) + offset_of!(SyscallEntry, user_context);
pub const OFF_WINDOW_OPEN: usize =
    offset_of!(Area, cpu) + offset_of!(Cpu, window) + offset_of!(WindowState, open);

// `current()` reads `gs:[0]`, and `timer_isr` tests one byte at
// `OFF_WINDOW_OPEN`: the asm's assumptions, held at build time.
const _: () = assert!(offset_of!(Area, self_ptr) == 0);
const _: () = assert!(OFF_WINDOW_OPEN < size_of::<Area>());

static AREAS: [Area; MAX_CPUS] = [const { Area::ZERO }; MAX_CPUS];

/// The boot CPU's area, addressable before `%gs` points at it: `gdt::init`
/// builds the boot CPU's GDT/TSS through this, then calls [`init`].
pub fn boot_area() -> &'static Area {
    &AREAS[0]
}

/// Publish the boot CPU's area: write its self-pointer and point `%gs`'s
/// base at it. Called twice on the boot CPU — at `kernel_main`'s first
/// statement (`arch::cpu::init_local`: everything below, including
/// `fs::init`, reads per-CPU state) and again by `gdt::init` after its
/// selector loads reset the base. An AP never calls it (it would claim area
/// 0): the BSP runs [`prepare_ap`] and the AP [`set_gs_base`]. Also installs
/// the state sentinels into every area (the static is all-zero `.bss`).
pub fn init() {
    for area in AREAS.iter() {
        area.cpu.install_sentinels();
    }
    let area = &AREAS[0];
    area.self_ptr
        .store(area as *const Area as u64, Ordering::Release);
    area.cpu.set_index(0);
    area.cpu.online.store(true, Ordering::Release);
    super::gsgate::install(area as *const Area as u64);
}

/// Make area `index` addressable for the AP about to be started on it: its
/// self-pointer and index, written by the BSP before the SIPI (the AP's
/// first `current()` reads `gs:[0]`). Returns the area's address, which the
/// trampoline loads into the AP's `IA32_GS_BASE`. `None` for index 0 (the
/// BSP's) or out of range.
pub fn prepare_ap(index: usize) -> Option<u64> {
    if index == 0 || index >= MAX_CPUS {
        return None;
    }
    let area = &AREAS[index];
    area.self_ptr
        .store(area as *const Area as u64, Ordering::Release);
    area.cpu.set_index(index as u32);
    Some(area as *const Area as u64)
}

/// Point this CPU's `IA32_GS_BASE` at `area` again — an AP after
/// `gdt::init_cpu`, whose `GS` selector load reset the hidden base to 0.
pub fn set_gs_base(area: u64) {
    super::gsgate::install(area);
}

/// The current CPU's area: `gs:[0]` holds the area's own address. A shared
/// reference: hold it as long as convenient (every member is an atomic or a
/// cell reached through an accessor), but only on the CPU that fetched it —
/// a task that can migrate (S8.3) re-fetches after a park.
#[inline]
pub fn current() -> &'static Area {
    // SAFETY: in ring 0 `%gs`'s base is this CPU's `Area` (`init`, the AP
    // bring-up, and every ring-3 entry's `swapgs`, `arch::gsgate`), set
    // before the first per-CPU read. `self_ptr` at offset 0 names the area,
    // an element of the `AREAS` static, so the reference is in bounds and
    // `'static`; `Area: Sync` makes sharing it sound.
    unsafe {
        let area: u64;
        asm!(
            "mov {}, gs:[0]",
            out(reg) area,
            options(nostack, preserves_flags, readonly)
        );
        &*(area as *const Area)
    }
}

/// The area of CPU `index`: the bring-up, the IPI senders and the tests.
pub fn area(index: usize) -> Option<&'static Area> {
    AREAS.get(index)
}

/// Point this CPU's `RSP0` (the ring-0 stack of the next user trap) at
/// `top` (the scheduler, at every switch).
pub fn set_rsp0(top: u64) {
    // SAFETY: the TSS of the CPU running this, written only by that CPU
    // (here) after `init_cpu`; no reference to it is live (the descriptor
    // holds its address, the hardware reads it). The scheduler, the only
    // caller outside the suite, runs with interrupts off, so no handler on
    // this CPU sees the store half done.
    unsafe {
        (*current().tss_ptr()).privilege_stack_table[0] = x86_64::VirtAddr::new(top);
    }
}

/// Snapshot of the registers at this CPU's last `syscall` entry.
pub fn user_context() -> EntrySnapshot {
    // SAFETY: only this CPU touches its own context (the entry asm, and
    // this pair of by-value accessors); no reference into it outlives a
    // call, so the copy aliases nothing.
    unsafe { *current().syscall.user_context.get() }
}

/// Replace this CPU's captured context.
pub fn set_user_context(context: EntrySnapshot) {
    // SAFETY: as in `user_context`.
    unsafe { *current().syscall.user_context.get() = context }
}
