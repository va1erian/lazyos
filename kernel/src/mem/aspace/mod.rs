//! S6: the address space as the neutral kernel names it.
//!
//! An [`AddressSpace`] is an opaque, `Copy` handle. Tasks that hold the same
//! one are threads of one process, which is why the task, signal and timer
//! code key their per-process state by it. What it is underneath is the
//! backend's business (`arch::aspace`, which also builds every handle):
//! neutral code compares, stores and passes handles, and every page-table
//! call of the backend takes one. A handle carries a generation, so a space
//! built on recycled tables is unequal to its dead predecessor
//! ([`AddressSpace::same_tables`] says when two are built on the same ones).
//!
//! A TLB flush names the space whose translations changed, what changed
//! ([`Span`]) and which CPUs must drop them ([`Targets`], computed by
//! `mem::tlb`, which owns the policy of which CPUs may hold a space).

pub use crate::arch::aspace::AddressSpace;

mod leaf;
pub use leaf::{Cache, Fault, Kind, Leaf, MapError, Mapped, Prot, Visit};

/// What a TLB flush drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Span {
    /// `pages` pages from the page-aligned `va` (at least one).
    Pages { va: u64, pages: u64 },
    /// Every translation, the kernel's included.
    All,
}

impl Span {
    /// The one page at the page-aligned `va`.
    #[inline(always)]
    pub const fn page(va: u64) -> Self {
        Span::Pages { va, pages: 1 }
    }
}

/// Which CPUs a TLB flush reaches: this one, and others by index (bit `i`
/// is CPU `i`; `arch::cpu::MAX_CPUS` is at most 64, asserted in
/// `mem::tlb`). This CPU is never in `others`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Targets {
    pub here: bool,
    pub others: u64,
}

impl Targets {
    /// This CPU alone.
    pub const HERE: Self = Self {
        here: true,
        others: 0,
    };
}
