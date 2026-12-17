//! The x86-64 encoding of `mem::AddressSpace`: the physical address of the
//! space's PML4, with a generation in the bits below the page. Only this
//! backend turns a handle into a table ([`AddressSpace::root`]); the rest of
//! the kernel compares, stores and passes handles.
//!
//! The generation: a space built on a recycled root frame gets a handle
//! unequal to the dead one's, so a key a dead space left behind (a booking,
//! a futex key, a mapping record) cannot name its successor. Generations
//! cycle through 1..=4095; generation 0 is the kernel's own spaces. A stale
//! key aliases a new space only if the same frame comes back after exactly a
//! multiple of 4095 spaces were built, which the teardown that forgets every
//! key keeps from mattering.

use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::mem::PhysAddr;

/// The handle bits below the root's page: the generation.
const GENERATION: u64 = crate::mem::PAGE_SIZE - 1;

/// The generation the next [`AddressSpace::fresh`] takes.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);

/// An address space: a program's, or the kernel's own. Opaque outside the
/// backend: `Copy`, comparable, and a number for keys ([`AddressSpace::raw`]).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct AddressSpace(u64);

impl AddressSpace {
    /// No address space: an empty task slot or record.
    pub const NONE: Self = Self(0);

    /// The kernel's space whose top-level table is `root` (generation 0):
    /// the boot space, built once and never freed.
    #[inline]
    pub(in crate::arch::x86_64) const fn from_root(root: PhysAddr) -> Self {
        Self(root.as_u64())
    }

    /// A program's space just built on `root`, with the next generation.
    pub(in crate::arch::x86_64) fn fresh(root: PhysAddr) -> Self {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed) % GENERATION + 1;
        Self(root.as_u64() | generation)
    }

    /// The top-level table, for the page-table code.
    #[inline]
    pub(in crate::arch::x86_64) const fn root(self) -> PhysAddr {
        PhysAddr::new(self.0 & !GENERATION)
    }

    /// Which space built on the same tables this is (0: the kernel's).
    #[inline]
    pub const fn generation(self) -> u64 {
        self.0 & GENERATION
    }

    /// Whether `self` and `other` are built on the same tables, whatever
    /// their generations: a space on a recycled root against its dead
    /// predecessor's records.
    #[inline]
    pub const fn same_tables(self, other: Self) -> bool {
        self.0 & !GENERATION == other.0 & !GENERATION
    }

    /// A number naming the space's tables, the same for every generation
    /// built on them: for messages that name what is being freed.
    #[inline]
    pub const fn tables_id(self) -> u64 {
        self.0 & !GENERATION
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
