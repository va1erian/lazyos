//! S6: the address space as the neutral kernel names it.
//!
//! An [`AddressSpace`] is an opaque, `Copy` handle. Tasks that hold the same
//! one are threads of one process, which is why the task, signal and timer
//! code key their per-process state by it. What it is underneath is the
//! backend's business: on x86-64 it is the physical address of the space's
//! top-level table (the PML4), and [`AddressSpace::root`] hands that to the
//! page-table code. Neutral code compares, stores and passes handles, and
//! never turns one into a table itself.
//!
//! The bits below the page hold a generation: a space built on a recycled
//! root frame gets a handle unequal to the dead one's, so a key a dead
//! space left behind (a booking, a futex key, a mapping record) cannot name
//! its successor. Generations cycle through 1..=4095; generation 0 is the
//! kernel's own spaces. A stale key aliases a new space only if the same
//! frame comes back after exactly a multiple of 4095 spaces were built,
//! which the teardown that forgets every key keeps from mattering.
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use super::PhysAddr;

mod leaf;
pub use leaf::{Cache, Fault, Kind, Leaf, MapError, Mapped, Prot, Visit};

/// The handle bits below the root's page: the generation.
const GENERATION: u64 = super::PAGE_SIZE - 1;

/// The generation the next [`AddressSpace::fresh`] takes.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);

/// An address space: a program's, or the kernel's own.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct AddressSpace(u64);

impl AddressSpace {
    /// No address space: an empty task slot or record.
    pub const NONE: Self = Self(0);

    /// The kernel's space whose top-level table is `root` (generation 0):
    /// the boot space, built once and never freed.
    #[inline]
    pub const fn from_root(root: PhysAddr) -> Self {
        Self(root.as_u64())
    }

    /// A program's space just built on `root`, with the next generation.
    pub fn fresh(root: PhysAddr) -> Self {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed) % GENERATION + 1;
        Self(root.as_u64() | generation)
    }

    /// The top-level table, for the page-table code.
    #[inline]
    pub const fn root(self) -> PhysAddr {
        PhysAddr::new(self.0 & !GENERATION)
    }

    /// Which space built on [`AddressSpace::root`] this is (0: the kernel's).
    #[inline]
    pub const fn generation(self) -> u64 {
        self.0 & GENERATION
    }

    /// Whether this is [`AddressSpace::NONE`].
    #[inline]
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// The handle as a number, for a key kept in an atomic and for traces.
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// The handle [`AddressSpace::raw`] gave.
    #[inline]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

impl fmt::Debug for AddressSpace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "AddressSpace({:#x}/{})",
            self.root().as_u64(),
            self.generation()
        )
    }
}

impl fmt::LowerHex for AddressSpace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::LowerHex::fmt(&self.0, f)
    }
}
