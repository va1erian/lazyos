//! The handles and their tables: slot `n` of [`SPACES`] is the space whose
//! handle is `(generation << 32) | (n + 1)`. Slot 0 is the boot space
//! (generation 0, never freed); a freed slot comes back under the next
//! generation, so a key a dead space left behind does not name its
//! successor until the generations wrap (4095 of them, as on x86-64).

use crate::mem::aspace::Leaf;
use crate::sync::lock::Lock;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::fmt;

/// One space's pages: page address to leaf.
pub type Table = BTreeMap<u64, Leaf>;

/// The handle bits naming the slot (plus one, so 0 is no space).
const SLOT: u64 = 0xffff_ffff;
/// Generations cycle through `1..=GENERATIONS`, as x86-64's below a page
/// (the contract suite holds every backend to it); 0 is the boot space's.
const GENERATIONS: u64 = crate::mem::PAGE_SIZE - 1;

/// An address space: opaque, `Copy`, comparable, and a number for keys.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(transparent)]
pub struct AddressSpace(u64);

/// The kernel's own space: slot 0, generation 0.
pub const BOOT: AddressSpace = AddressSpace(1);

impl AddressSpace {
    /// No address space: an empty task slot or record.
    pub const NONE: Self = Self(0);

    /// Which space built on the same slot this is (0: the kernel's).
    #[inline]
    pub const fn generation(self) -> u64 {
        self.0 >> 32
    }

    /// Whether `self` and `other` are built on the same slot.
    #[inline]
    pub const fn same_tables(self, other: Self) -> bool {
        self.0 & SLOT == other.0 & SLOT
    }

    /// A number naming the space's slot, the same for every generation.
    #[inline]
    pub const fn tables_id(self) -> u64 {
        self.0 & SLOT
    }

    /// Whether this is [`AddressSpace::NONE`].
    #[inline]
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// The handle as a number.
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// The handle [`AddressSpace::raw`] gave.
    #[inline]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// The slot this handle names, if it names one.
    fn slot(self) -> Option<usize> {
        usize::try_from(self.tables_id().checked_sub(1)?).ok()
    }
}

impl fmt::Debug for AddressSpace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "AddressSpace({}/{})",
            self.tables_id(),
            self.generation()
        )
    }
}

impl fmt::LowerHex for AddressSpace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::LowerHex::fmt(&self.0, f)
    }
}

/// One slot: the generation it is on, and its table while live.
struct Slot {
    generation: u64,
    table: Option<Table>,
}

/// Every space's table.
pub struct Spaces {
    slots: Vec<Slot>,
    next_generation: u64,
}

/// The tables, behind one lock: a caller's closure never runs under it
/// (`aspace::leaves_in` copies first), so nothing re-enters it.
pub static SPACES: Lock<Spaces> = Lock::new(
    "wasm address spaces",
    Spaces {
        slots: Vec::new(),
        next_generation: 0,
    },
);

impl Spaces {
    /// Slot 0, the boot space, made on first use.
    fn boot(&mut self) {
        if self.slots.is_empty() {
            self.slots.push(Slot {
                generation: 0,
                table: Some(Table::new()),
            });
        }
    }

    /// A fresh, empty space in a free slot (or a new one).
    pub fn create(&mut self) -> Option<AddressSpace> {
        self.boot();
        let generation = self.next_generation % GENERATIONS + 1;
        self.next_generation += 1;
        let index = match self.slots.iter().position(|slot| slot.table.is_none()) {
            Some(index) => index,
            None => {
                self.slots.push(Slot {
                    generation: 0,
                    table: None,
                });
                self.slots.len() - 1
            }
        };
        // The handle first: a slot past what a handle can name stays empty.
        let id = u64::try_from(index).ok()? + 1;
        if id > SLOT {
            return None;
        }
        let slot = &mut self.slots[index];
        slot.generation = generation;
        slot.table = Some(Table::new());
        Some(AddressSpace(generation << 32 | id))
    }

    /// Free `space`'s slot; whether it named a live one.
    pub fn free(&mut self, space: AddressSpace) -> bool {
        if space == BOOT {
            return false;
        }
        match self.live_mut(space) {
            Some(table) => {
                *table = None;
                true
            }
            None => false,
        }
    }

    /// The live table `space` names (its generation must match).
    pub fn table(&self, space: AddressSpace) -> Option<&Table> {
        let slot = self.slots.get(space.slot()?)?;
        if slot.generation != space.generation() {
            return None;
        }
        slot.table.as_ref()
    }

    /// The live slot's table cell `space` names.
    fn live_mut(&mut self, space: AddressSpace) -> Option<&mut Option<Table>> {
        let slot = self.slots.get_mut(space.slot()?)?;
        if slot.generation != space.generation() || slot.table.is_none() {
            return None;
        }
        Some(&mut slot.table)
    }
}

/// Run `f` on `space`'s table, `None` when the handle names no live space.
pub fn with_space<R>(space: AddressSpace, f: impl FnOnce(&mut Table) -> R) -> Option<R> {
    let mut spaces = SPACES.lock();
    spaces.boot();
    spaces.live_mut(space)?.as_mut().map(f)
}
