//! A CPU's own state, as the neutral kernel reads it (S3,
//! docs/arch-abstraction-plan.md section 3.2; docs/smp-plan.md S8.1).
//!
//! Everything the entry paths and the scheduler touch before they can name a
//! task — the current task slot, the published address space, the preemption
//! bookkeeping, the interrupts-off span and the interrupt-window state —
//! lives in one [`Cpu`] per CPU. The backend owns where the blocks are and
//! how the running CPU finds its own (`arch::cpu::local()`, one `%gs` load on
//! x86-64), and keeps what only it needs beside this struct (the x86-64 area
//! wraps it with the TSS, the GDT, the stacks, the `syscall` gate's scratch
//! and the IPI mailboxes). Neutral code reaches a CPU only through
//! `arch::cpu::{local, area}`.
//!
//! **Shared references only.** `local()` and `area()` hand out `&'static
//! Cpu`: the owning CPU, an interrupt handler that re-enters it and a remote
//! waker all hold one at once, so a `&mut` would alias. Every member is an
//! atomic.

mod state;

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

pub use state::{IrqOffSpan, PreemptState, WindowState};

/// One CPU's neutral state. `repr(C)`: the backend lays it out inside its
/// own per-CPU block and its entry code reads [`Cpu::window`]'s `open`
/// through a fixed offset (asserted where the backend computes it).
#[repr(C)]
pub struct Cpu {
    /// The CPU's index (0 on the boot CPU, below `arch::cpu::MAX_CPUS`):
    /// written by the backend before the CPU runs on the block.
    index: AtomicU32,
    /// Set when the CPU finished its init (the boot CPU at boot, another CPU
    /// at the end of its bring-up): published `Release` by its own CPU,
    /// read `Acquire` by everything that decides which CPUs to involve.
    pub online: AtomicBool,
    /// The task slot currently running here (`u64`-shaped so the
    /// `usize::MAX` sentinels survive; read with `task::current()`).
    pub current: AtomicU64,
    /// The address space this CPU runs (`AddressSpace::raw`): published by
    /// `mem::switch_to` after it loads the table, and by `mem::init` for the
    /// boot CPU (0 before). `mem::active_space` reads it, and
    /// `mem::tlb::others_on` proves with it that no other CPU still runs on
    /// a space being freed.
    pub space: AtomicU64,
    /// Set while this CPU halts with interrupts on after dropping the entry
    /// lock (`sync::entry::halt`): the one ring-0 context that runs without
    /// the hold, so the first gate that interrupts it takes the lock (and
    /// clears this) instead of panicking.
    pub entry_halt: AtomicBool,
    pub preempt: PreemptState,
    pub irqoff: IrqOffSpan,
    pub window: WindowState,
}

impl Cpu {
    /// The all-zero state: **every byte of this value is zero**, so the
    /// backend's static table of blocks stays in `.bss`. The `u64::MAX`
    /// sentinels are written by [`Cpu::install_sentinels`] at boot.
    // A byte pattern the static initializer copies, never a shared constant.
    #[allow(clippy::declare_interior_mutable_const)]
    pub const ZERO: Cpu = Cpu {
        index: AtomicU32::new(0),
        online: AtomicBool::new(false),
        current: AtomicU64::new(0),
        space: AtomicU64::new(0),
        entry_halt: AtomicBool::new(false),
        preempt: PreemptState::ZERO,
        irqoff: IrqOffSpan::ZERO,
        window: WindowState::ZERO,
    };

    /// The CPU's index (0 on the boot CPU).
    pub fn index(&self) -> u32 {
        self.index.load(Ordering::Relaxed)
    }

    /// Record the index of the CPU about to run on this block (the backend,
    /// before that CPU starts).
    pub(crate) fn set_index(&self, index: u32) {
        self.index.store(index, Ordering::Relaxed);
    }

    /// Install the "nothing charged, nothing pending" sentinels the code
    /// expects (`u64::MAX` = none). The backend calls it for every block at
    /// boot; the zero values are never read before (no span is open, no
    /// selection made).
    pub(crate) fn install_sentinels(&self) {
        self.preempt.selected.store(u64::MAX, Ordering::Relaxed);
        self.preempt.handoff_from.store(u64::MAX, Ordering::Relaxed);
        self.preempt.handoff_to.store(u64::MAX, Ordering::Relaxed);
        self.irqoff.nr.store(u64::MAX, Ordering::Relaxed);
    }
}
