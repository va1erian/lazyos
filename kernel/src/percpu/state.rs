//! The members of a CPU's neutral state (`percpu::Cpu`), each with its
//! all-zero value. Everything here is an atomic or an `UnsafeCell`: a
//! `&Cpu` is shared — the owning CPU, its interrupt handlers and (for the
//! atomics) other CPUs all hold one — so nothing in it may be mutated
//! through a plain field (docs/architecture/smp.md, "Per-CPU areas").

// The `ZERO` consts are interior-mutable on purpose: each is a byte pattern
// the static initializer copies, never a shared constant read.
#![allow(clippy::declare_interior_mutable_const)]

use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicU8};

/// The interrupts-off span being charged (was `arch/irqoff.rs` globals).
#[repr(C)]
pub struct IrqOffSpan {
    /// Its start in TSC cycles (0 = none).
    pub start: AtomicU64,
    /// The syscall it is charged to (`u64::MAX` = none).
    pub nr: AtomicU64,
    /// Where it began.
    pub from: AtomicPtr<core::panic::Location<'static>>,
    /// The task whose syscall the span belongs to.
    pub task: AtomicU64,
}

/// The interrupt-window state (was `arch/irq_window.rs` globals; `open` is
/// read by `timer_isr`'s asm through `%gs`).
#[repr(C)]
pub struct WindowState {
    /// Nonzero while a window is open.
    pub open: AtomicU8,
    /// TSC when the last window closed (or the span began).
    pub last: AtomicU64,
    /// Windows opened, and ticks taken inside them, since boot.
    pub opened: AtomicU64,
    pub window_ticks: AtomicU64,
    /// Ticks taken in windows that the scheduler has not charged yet.
    pub uncharged: AtomicU64,
    /// Interrupt work was latched during this CPU's syscall (a window
    /// opened, i8042 bytes collected) and waits for its return
    /// (`task::irqwork`).
    pub deferred: AtomicBool,
}

/// The wake/preemption bookkeeping (was `task/preempt.rs` globals). All of
/// it is read and written by the CPU that owns it; the atomic types are for
/// S8.3's remote wakes (a waker storing into the target CPU's
/// `need_resched`).
#[repr(C)]
pub struct PreemptState {
    /// A wake made a task more deserving of the CPU than the current one.
    pub need_resched: AtomicBool,
    /// Set by `preempt_point` for the yield it makes: the scheduler entry
    /// that follows is a preemption, not a park or a voluntary yield.
    pub preempting: AtomicBool,
    /// The task whose last selection charge is still open, and when it was
    /// charged (monotonic ns).
    pub selected: AtomicU64,
    pub selected_at: AtomicU64,
    /// The end of the selected task's minimum slice (monotonic ns).
    pub slice_end: AtomicU64,
    /// When a deserving same-class wake deferred by the minimum slice falls
    /// due (0: none pending).
    pub deferred: AtomicU64,
    /// The pending handoff: the task that will park, and the one to run then.
    pub handoff_from: AtomicU64,
    pub handoff_to: AtomicU64,
}

impl IrqOffSpan {
    pub const ZERO: IrqOffSpan = IrqOffSpan {
        start: AtomicU64::new(0),
        nr: AtomicU64::new(0),
        from: AtomicPtr::new(core::ptr::null_mut()),
        task: AtomicU64::new(0),
    };
}

impl WindowState {
    pub const ZERO: WindowState = WindowState {
        open: AtomicU8::new(0),
        last: AtomicU64::new(0),
        opened: AtomicU64::new(0),
        window_ticks: AtomicU64::new(0),
        uncharged: AtomicU64::new(0),
        deferred: AtomicBool::new(false),
    };
}

impl PreemptState {
    pub const ZERO: PreemptState = PreemptState {
        need_resched: AtomicBool::new(false),
        preempting: AtomicBool::new(false),
        selected: AtomicU64::new(0),
        selected_at: AtomicU64::new(0),
        slice_end: AtomicU64::new(0),
        deferred: AtomicU64::new(0),
        handoff_from: AtomicU64::new(0),
        handoff_to: AtomicU64::new(0),
    };
}
