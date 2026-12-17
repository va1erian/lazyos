//! The x86-64 members of a per-CPU area (`arch::percpu::Area`), each with
//! its all-zero value: the Linux `syscall` gate's scratch and the state an
//! IPI or NMI lands on. Like the neutral members (`crate::percpu`), every
//! one is an atomic or an `UnsafeCell`, because a `&Area` is shared.

// The `ZERO` consts are interior-mutable on purpose: each is a byte pattern
// the static initializer copies, never a shared constant read.
#![allow(clippy::declare_interior_mutable_const)]

use core::cell::UnsafeCell;
#[cfg(lazyos_tests)]
use core::sync::atomic::AtomicU8;
use core::sync::atomic::{AtomicBool, AtomicU64};

use crate::arch::linux::EntrySnapshot;

/// The Linux `syscall` entry's transient state (was `arch/linux.rs` globals).
/// The entry asm reads and writes all three fields `gs:`-relative; the
/// layout is pinned by `percpu_entry_asm_offsets_match_the_layout`.
#[repr(C)]
pub struct SyscallEntry {
    /// Kernel stack top the next Linux `syscall` switches to (the scheduler
    /// writes it alongside the TSS `RSP0` at every switch).
    pub stack: AtomicU64,
    /// Scratch for the user RSP during entry (only touched with interrupts
    /// disabled, before dispatch can be preempted).
    pub saved_user_rsp: AtomicU64,
    /// User register state captured at `syscall` entry (Linux preserves
    /// these across the syscall; `clone` builds a child thread's first frame
    /// from them). Only its own CPU touches it: the entry asm, and
    /// `percpu::user_context`/`set_user_context` by value.
    pub user_context: UnsafeCell<EntrySnapshot>,
}

/// The state an IPI or NMI lands on and the bring-up stamps (S8.2).
#[repr(C)]
pub struct IpiState {
    /// The TSC this CPU read just before publishing `online` (the bring-up
    /// logs the latency the BSP sees; it is not a skew measure).
    pub tsc_entry: AtomicU64,
    /// The TSC offset the coherence gate measured for this CPU when it was
    /// accepted (cycles; logged with its `online` line).
    pub tsc_skew: AtomicU64,
    /// Shootdown request (`arch::smp::shootdown`): the first virtual address
    /// and the page count to invalidate (0 and 0 = everything; a long range
    /// flushes everything), valid while `sd_req != sd_ack`.
    pub sd_addr: AtomicU64,
    pub sd_pages: AtomicU64,
    /// The generation of the last request posted to this CPU, and of the
    /// last one it served. A sender posts only when the two are equal, so a
    /// request is never overwritten before it is served.
    pub sd_req: AtomicU64,
    pub sd_ack: AtomicU64,
    /// Set by the STOP handler just before this CPU halts for good (the
    /// panicking CPU waits on it; the suite restarts the CPU afterwards).
    pub stopped: AtomicBool,
    /// NMIs this CPU's handler ran (`arch::nmi`).
    pub nmis: AtomicU64,
    /// The TSC coherence exchange (`arch::smp::tscsync`): the step counter
    /// both sides wait on, the AP's two reads and the BSP's, and whether the
    /// AP has reached its half.
    pub sy_state: AtomicU64,
    pub sy_t1: AtomicU64,
    pub sy_tb: AtomicU64,
    pub sy_t2: AtomicU64,
    pub sy_ready: AtomicBool,
    /// Test rig: cycles this AP adds to its TSC reads in the exchange.
    #[cfg(lazyos_tests)]
    pub tsc_bias: AtomicU64,
    /// Test rig: what this CPU's NMI handler does instead of the hang report
    /// (`arch::nmi::TestMode`; 0 = the real report).
    #[cfg(lazyos_tests)]
    pub nmi_test: AtomicU8,
    /// Test rig: the points of `ap_entry` before its IDT load where this AP
    /// stops for the BSP to send it an NMI (a bit each), and the point it
    /// is stopped at (0: running).
    #[cfg(lazyos_tests)]
    pub early_pause: AtomicU8,
    #[cfg(lazyos_tests)]
    pub early_paused: AtomicU8,
    /// Test rig: a function for this CPU to run in its next reschedule IPI
    /// (0: none), its argument, its result and a completion generation. The
    /// suite uses it to make an AP touch memory on demand, which is the only
    /// way to prove its TLB holds (or no longer holds) a translation.
    #[cfg(lazyos_tests)]
    pub job: AtomicU64,
    #[cfg(lazyos_tests)]
    pub job_arg: AtomicU64,
    #[cfg(lazyos_tests)]
    pub job_result: AtomicU64,
    #[cfg(lazyos_tests)]
    pub job_done: AtomicU64,
}

impl SyscallEntry {
    pub(super) const ZERO: SyscallEntry = SyscallEntry {
        stack: AtomicU64::new(0),
        saved_user_rsp: AtomicU64::new(0),
        user_context: UnsafeCell::new(EntrySnapshot::ZEROED),
    };
}

impl IpiState {
    pub(super) const ZERO: IpiState = IpiState {
        tsc_entry: AtomicU64::new(0),
        tsc_skew: AtomicU64::new(0),
        sd_addr: AtomicU64::new(0),
        sd_pages: AtomicU64::new(0),
        sd_req: AtomicU64::new(0),
        sd_ack: AtomicU64::new(0),
        stopped: AtomicBool::new(false),
        nmis: AtomicU64::new(0),
        sy_state: AtomicU64::new(0),
        sy_t1: AtomicU64::new(0),
        sy_tb: AtomicU64::new(0),
        sy_t2: AtomicU64::new(0),
        sy_ready: AtomicBool::new(false),
        #[cfg(lazyos_tests)]
        tsc_bias: AtomicU64::new(0),
        #[cfg(lazyos_tests)]
        nmi_test: AtomicU8::new(0),
        #[cfg(lazyos_tests)]
        early_pause: AtomicU8::new(0),
        #[cfg(lazyos_tests)]
        early_paused: AtomicU8::new(0),
        #[cfg(lazyos_tests)]
        job: AtomicU64::new(0),
        #[cfg(lazyos_tests)]
        job_arg: AtomicU64::new(0),
        #[cfg(lazyos_tests)]
        job_result: AtomicU64::new(0),
        #[cfg(lazyos_tests)]
        job_done: AtomicU64::new(0),
    };
}
