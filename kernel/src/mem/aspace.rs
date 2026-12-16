//! S6: the address space as the neutral kernel names it.
//!
//! An [`AddressSpace`] is an opaque, `Copy` handle. Tasks that hold the same
//! one are threads of one process, which is why the task, signal and timer
//! code key their per-process state by it. What it is underneath is the
//! backend's business: on x86-64 it is the physical address of the space's
//! top-level table (the PML4), and [`AddressSpace::root`] hands that to the
//! page-table code. Neutral code compares, stores and passes handles, and
//! never turns one into a table itself.
use core::fmt;

use super::PhysAddr;

/// An address space: a program's, or the kernel's own.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct AddressSpace(u64);

impl AddressSpace {
    /// No address space: an empty task slot or record.
    pub const NONE: Self = Self(0);

    /// The space whose top-level table is `root`.
    #[inline]
    pub const fn from_root(root: PhysAddr) -> Self {
        Self(root.as_u64())
    }

    /// The top-level table, for the page-table code.
    #[inline]
    pub const fn root(self) -> PhysAddr {
        PhysAddr::new(self.0)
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
        write!(f, "AddressSpace({:#x})", self.0)
    }
}

impl fmt::LowerHex for AddressSpace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::LowerHex::fmt(&self.0, f)
    }
}
