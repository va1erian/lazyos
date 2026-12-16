//! S6, what a page of an address space is, in the kernel's terms: the frame
//! behind it, what may be done with it ([`Prot`]), what the kernel asked it
//! to be ([`Kind`]) and its memory type ([`Cache`]). The backend packs a
//! [`Leaf`] into its page-table entry and unpacks it again; neutral code
//! never sees an entry. A present page is always readable (there is no
//! read bit: `mprotect(PROT_NONE)` of a resident page still leaves it
//! readable, a known gap).

use super::super::PhysAddr;

/// What a mapping allows on its page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Prot {
    /// Stores are allowed.
    pub write: bool,
    /// Instruction fetches are allowed.
    pub exec: bool,
    /// The program may touch it, not only the kernel.
    pub user: bool,
}

impl Prot {
    /// A kernel page the kernel reads and writes but never runs.
    pub const KERNEL_DATA: Self = Self {
        write: true,
        exec: false,
        user: false,
    };

    /// The program's page with `vma`'s protection.
    pub fn of_vma(vma: crate::mem::vma::Prot) -> Self {
        Self {
            write: vma.has_write(),
            exec: vma.has_exec(),
            user: true,
        }
    }

    /// The same protection without stores.
    pub const fn read_only(self) -> Self {
        Self {
            write: false,
            ..self
        }
    }
}

/// What the kernel asked a page to be. The backend keeps it with the page;
/// on x86-64 it is software bits of the entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Kind {
    /// Memory this space owns alone (or the kernel's own memory).
    #[default]
    Anon,
    /// A frame shared read-only after `fork`; the first store copies it.
    Cow,
    /// A frame every space that maps it shares, stores and all
    /// (`MAP_SHARED`): `fork` gives the child the same frame.
    Shared,
    /// A device's registers: not RAM, never counted, freed or inherited.
    Mmio,
    /// A driver's DMA buffer: RAM a device writes behind the CPU, so never
    /// copy-on-write and not inherited by `fork`.
    Dma,
}

/// The memory type of a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Cache {
    /// Ordinary cached memory.
    #[default]
    WriteBack,
    /// Device registers: every access goes to the device.
    Uncached,
    /// A frame buffer: stores combine on their way to the device.
    WriteCombining,
}

/// One page of an address space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leaf {
    /// The frame the page is.
    pub frame: PhysAddr,
    /// What the mapping allows.
    pub prot: Prot,
    /// What the page is to the kernel.
    pub kind: Kind,
    /// Its memory type.
    pub cache: Cache,
}

impl Leaf {
    /// Cached memory of `kind` with `prot`.
    pub const fn new(frame: PhysAddr, prot: Prot, kind: Kind) -> Self {
        Self {
            frame,
            prot,
            kind,
            cache: Cache::WriteBack,
        }
    }

    /// Whether the leaf is the program's memory a teardown, `munmap` or a
    /// resident count deals with: a user page that is RAM (not MMIO).
    pub fn is_user_ram(&self) -> bool {
        self.prot.user && self.kind != Kind::Mmio
    }
}

/// A present page found by a lookup: the leaf, and the size of the page
/// mapping the address (a huge page maps more than [`super::super::PAGE_SIZE`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mapped {
    /// The leaf. `prot.user` holds only if every level of the walk allows
    /// the program in.
    pub leaf: Leaf,
    /// Bytes the leaf maps; its frame is the first of them.
    pub span: u64,
}

impl Mapped {
    /// The physical address of `va` inside this page.
    pub fn phys_of(&self, va: u64) -> u64 {
        self.leaf.frame.as_u64() + (va & (self.span - 1))
    }
}

/// Why a page could not be mapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapError {
    /// A table the walk needs could not be allocated: a shortage.
    NoFrames,
    /// The address is already mapped.
    Present,
    /// A huge page covers the address.
    Huge,
}

/// What a walk over leaves does with the one it visits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visit {
    /// Leave it as it is.
    Keep,
    /// Replace it (the backend keeps the hardware's own bookkeeping).
    Set(Leaf),
    /// Unmap it.
    Clear,
}

/// A page fault as the kernel needs to judge it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Fault {
    /// The address that faulted.
    pub addr: u64,
    /// The access was a store.
    pub write: bool,
    /// The access was an instruction fetch.
    pub exec: bool,
    /// The access came from the program, not the kernel.
    pub user: bool,
    /// A page was present: the access broke its protection.
    pub present: bool,
}

// The suites build faults of every shape; the kernel itself needs only some.
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
impl Fault {
    /// A load from a missing page.
    pub const NONE: Self = Self {
        addr: 0,
        write: false,
        exec: false,
        user: false,
        present: false,
    };
    /// A store.
    pub const WRITE: Self = Self {
        write: true,
        ..Self::NONE
    };
    /// An instruction fetch.
    pub const FETCH: Self = Self {
        exec: true,
        ..Self::NONE
    };
    /// An access from the program.
    pub const USER: Self = Self {
        user: true,
        ..Self::NONE
    };
    /// An access to a present page that its protection refused.
    pub const PRESENT: Self = Self {
        present: true,
        ..Self::NONE
    };
}

impl core::ops::BitOr for Fault {
    type Output = Self;

    /// Both faults' flags, at `self`'s address.
    fn bitor(self, other: Self) -> Self {
        Self {
            addr: self.addr,
            write: self.write || other.write,
            exec: self.exec || other.exec,
            user: self.user || other.user,
            present: self.present || other.present,
        }
    }
}

impl core::ops::BitOrAssign for Fault {
    fn bitor_assign(&mut self, other: Self) {
        *self = *self | other;
    }
}
