//! TLB shootdown (docs/smp-plan.md S8.2): the one place a page mapping is
//! invalidated everywhere it may be cached.
//!
//! A local `invlpg` (and a CR3 write) only cleans *this CPU's* TLB. The
//! moment more than one CPU exists, a mapping torn down here can survive in
//! another CPU's TLB — and a stale *writable* entry over a freed frame is a
//! use-after-free that faults no one. So every unmap or write-protect of a
//! page table a running task might be using goes through [`shootdown`]:
//! this module decides which CPUs may hold the space's translations
//! ([`targets`]) and the backend's `arch::aspace::flush` drops them, here
//! first, then on the others (on x86-64 a mailbox and a doorbell IPI, each
//! target invalidating in its handler, which obeys the window-safe
//! contract: no locks, no allocation, no task switch).
//!
//! The callers were derived mechanically (`grep -rn "tlb::flush" kernel/src`
//! plus the flush-by-CR3-write sites: `mem/cow.rs` fork flushes that way) --
//! see `docs/architecture/smp-audit.md`, S8.2's shootdown row.
//!
//! What stays local, and why. A fault resolve that only *tightens* nothing
//! and only *installs or loosens* an entry (demand-zero, a COW page made
//! writable in place, a shared page made writable) leaves a remote CPU at
//! worst with a stale read-only entry: its next store faults, the CPU drops
//! the entry, and `arch::spurious_fault` retries the store. The COW **copy**
//! is different: the faulting space drops its reference to the old frame,
//! and a stale entry on another CPU (a sibling thread) would keep *reading*
//! that frame, with no fault, after its other owner writes or frees it. That
//! path shoots down before it releases the frame.

use super::aspace::{Span, Targets};
use super::AddressSpace;
use crate::arch::aspace as backend;
use crate::mem::PAGE_SIZE;

/// Above this many pages a flush is one `flush_all` instead (a page-by-page
/// `invlpg` walk loses to it, and never truncating is the rule: a stale
/// entry left behind is a use-after-free that faults no one).
pub const FLUSH_ALL_ABOVE: u64 = 64;

// A target set is one bit per CPU index.
const _: () = assert!(crate::arch::cpu::MAX_CPUS <= 64);

/// The CPUs that may hold `space`'s translations: this one, and every other
/// CPU once more than one is online (none while this is the only one, the
/// whole of today's default boot, and nothing touched then). Not only the
/// CPUs running `space` now: a CPU that ran it and switched away lazily can
/// still hold entries. An offline CPU in the set is skipped by the backend;
/// one coming online drops every entry it has after `online` is published.
#[inline(always)]
pub fn targets(space: AddressSpace) -> Targets {
    let _ = space;
    let others = if crate::arch::smp::count() > 1 {
        !(1u64 << crate::arch::cpu::id())
    } else {
        0
    };
    Targets { here: true, others }
}

/// The online CPUs other than this one that run `space` (one bit per CPU
/// index): what `mem::free_user_table` refuses to free under. 0 whenever no
/// other CPU is online.
pub fn others_on(space: AddressSpace) -> u64 {
    use crate::arch::cpu;
    use core::sync::atomic::Ordering;
    let me = cpu::id() as usize;
    (0..cpu::MAX_CPUS)
        .filter(|&index| index != me)
        .filter(|&index| {
            cpu::area(index).is_some_and(|cpu| {
                cpu.online.load(Ordering::Acquire)
                    && cpu.space.load(Ordering::Acquire) == space.raw()
            })
        })
        .fold(0, |mask, index| mask | 1 << index)
}

/// Invalidate `[va, va + pages * PAGE_SIZE)` of `space` on every CPU that
/// may hold it: locally first (this CPU is certainly one of them), then the
/// others. With one CPU online this is exactly the local flush the kernel
/// did before SMP work began. `pages` must be at least 1 (use
/// [`shootdown_all`] for everything).
pub fn shootdown(space: AddressSpace, va: u64, pages: u64) {
    debug_assert!(pages > 0, "shootdown of no pages is shootdown_all");
    everywhere(space, Span::Pages { va, pages });
}

/// Invalidate everything (a PAT change, a fork that downgraded the parent's
/// leaves in place): the kernel half too, here and on every other CPU.
pub fn shootdown_all(space: AddressSpace) {
    everywhere(space, Span::All);
}

/// Drop `span` of `space` here, then on the others. The others are counted
/// only after this CPU's flush: on x86-64 `invlpg` and the `CR3` write
/// serialize, so the caller's page-table store is visible before the online
/// count is read, the sender's half of the pairing with a CPU coming online
/// (which flushes everything after it publishes `online`).
#[inline(always)]
fn everywhere(space: AddressSpace, span: Span) {
    backend::flush(space, span, Targets::HERE);
    let others = Targets {
        here: false,
        ..targets(space)
    };
    backend::flush(space, span, others);
}

/// Drop `va`'s translation in `space` from this CPU's TLB alone: for an
/// entry that was only installed or loosened, where another CPU's stale
/// copy costs it no more than a retried fault (see the module comment).
#[inline(always)]
pub fn local(space: AddressSpace, va: u64) {
    backend::flush(space, Span::page(va), Targets::HERE);
}

/// Translations of one space changed one page at a time, flushed on this
/// CPU as they are noted (exactly the `invlpg` each site did before) and on
/// the other CPUs once, for the span covered, at [`Batch::finish`]. A loop
/// that tears down many pages costs one cross-CPU round trip instead of one
/// per page.
///
/// The caller must `finish` before anything can observe the change as
/// final: before a frame the pages named is freed (the frame could be
/// reallocated while a remote CPU still writes through the stale entry) and
/// before the call returns to a caller that relies on the new rights.
#[must_use = "a Batch that is never finished leaves other CPUs' TLBs stale"]
pub struct Batch {
    space: AddressSpace,
    lo: u64,
    hi: u64,
}

impl Batch {
    #[inline]
    pub const fn new(space: AddressSpace) -> Self {
        Self {
            space,
            lo: u64::MAX,
            hi: 0,
        }
    }

    /// The space whose translations this batch drops.
    #[inline]
    pub fn space(&self) -> AddressSpace {
        self.space
    }

    /// `va`'s translation changed: drop it from this CPU's TLB now, and
    /// remember it for the others.
    #[inline]
    pub fn note(&mut self, va: u64) {
        let page = super::layout::page_down(va);
        local(self.space, page);
        self.lo = self.lo.min(page);
        self.hi = self.hi.max(page + PAGE_SIZE);
    }

    /// `va`'s translation changed and this CPU's TLB already dropped it
    /// (`arch::aspace::for_each_leaf` does): remember it for the others.
    #[inline]
    pub fn cover(&mut self, va: u64) {
        let page = super::layout::page_down(va);
        self.lo = self.lo.min(page);
        self.hi = self.hi.max(page + PAGE_SIZE);
    }

    /// Whether no page is pending for the other CPUs.
    #[inline]
    pub fn is_clean(&self) -> bool {
        self.hi <= self.lo
    }

    /// Flush the noted span on the other CPUs; the batch is empty after.
    #[inline]
    pub fn finish(&mut self) {
        if !self.is_clean() {
            let span = Span::Pages {
                va: self.lo,
                pages: (self.hi - self.lo) / PAGE_SIZE,
            };
            let targets = Targets {
                here: false,
                ..targets(self.space)
            };
            backend::flush(self.space, span, targets);
        }
        // Field by field: assigning a whole `Self` would run `drop` on the
        // old value while it still reads as pending.
        self.lo = u64::MAX;
        self.hi = 0;
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        debug_assert!(self.is_clean(), "tlb::Batch dropped with pages pending");
    }
}
