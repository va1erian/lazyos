//! The handles and their tables: slot `n` of [`SPACES`] is the space whose
//! handle is `(generation << 32) | (n + 1)`. Slot 0 is the boot space
//! (generation 0, never freed); a freed slot comes back under the next
//! generation, so a key a dead space left behind does not name its
//! successor until the generations wrap (4095 of them, as on x86-64).

use crate::mem::aspace::Leaf;
use crate::sync::lock::Lock;
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;
use wasmprog::Program;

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

/// One slot: the generation it is on, its table while live, and the
/// module of the program whose memory the space is, if it is one (WA2b:
/// such a space maps nothing in its table; the program's own memory, on
/// its Worker, holds its bytes).
struct Slot {
    generation: u64,
    table: Option<Table>,
    module: Option<Arc<Vec<u8>>>,
    /// What the loader found the module to be (its contract and memory),
    /// kept while the space lives: a WASI program's gate asks for it.
    program: Option<Program>,
    /// Whether a task started the program: a space runs its `_start` once;
    /// a later task on it is a thread of a WASI program that has an entry
    /// for one (WA4b), or is refused.
    started: bool,
    /// Bytes of the program's memory its uid has been charged for, from
    /// the loader's initial pages on (`program::settle`).
    charged: u64,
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
                module: None,
                program: None,
                started: false,
                charged: 0,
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
                    module: None,
                    program: None,
                    started: false,
                    charged: 0,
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
        slot.module = None;
        slot.program = None;
        slot.started = false;
        slot.charged = 0;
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
                if let Some(slot) = space.slot().and_then(|index| self.slots.get_mut(index)) {
                    slot.module = None;
                    slot.program = None;
                }
                true
            }
            None => false,
        }
    }

    /// Make live `space` a program's memory, run from `module` (which the
    /// loader found to be `program`), whose first `charged` bytes the
    /// loader charged; false when the handle
    /// names no live space other than the boot one, or the space has pages
    /// in its table or a module already (an `execve` gets a fresh space, so
    /// a second module is a caller's bug, refused).
    pub fn set_module(
        &mut self,
        space: AddressSpace,
        module: Arc<Vec<u8>>,
        program: Program,
        charged: u64,
    ) -> bool {
        if space == BOOT {
            return false;
        }
        let Some(index) = space.slot() else {
            return false;
        };
        match self.live_mut(space) {
            Some(Some(table)) if table.is_empty() => {}
            _ => return false,
        }
        match self.slots.get_mut(index) {
            Some(slot) if slot.module.is_none() && !slot.started => {
                slot.module = Some(module);
                slot.program = Some(program);
                slot.charged = charged;
                true
            }
            _ => false,
        }
    }

    /// The module of the program whose memory live `space` is, the first
    /// time a task asks to run it; `None` after that. The space lets its
    /// bytes go: the host keeps its own copy once the program is loaded.
    pub fn start(&mut self, space: AddressSpace) -> Option<(Arc<Vec<u8>>, Program)> {
        self.module(space)?;
        let slot = self.slots.get_mut(space.slot()?)?;
        slot.started = true;
        Some((slot.module.take()?, slot.program?))
    }

    /// Whether live program `space` was started and is a WASI program
    /// with an entry for its threads: a new task on it is a thread.
    pub fn started_threads(&self, space: AddressSpace) -> bool {
        let started = space
            .slot()
            .and_then(|index| self.slots.get(index))
            .is_some_and(|slot| slot.started);
        started
            && self
                .program(space)
                .is_some_and(|p| p.kind == wasmprog::Kind::Wasi && p.threads)
    }

    /// What the loader found live program `space`'s module to be.
    pub fn program(&self, space: AddressSpace) -> Option<Program> {
        if !self.is_program(space) {
            return None;
        }
        self.slots.get(space.slot()?)?.program
    }

    /// Whether live `space` is a program's memory (its module may be gone
    /// to the task that started it).
    pub fn is_program(&self, space: AddressSpace) -> bool {
        let Some(slot) = space.slot().and_then(|index| self.slots.get(index)) else {
            return false;
        };
        slot.generation == space.generation()
            && slot.table.is_some()
            && (slot.module.is_some() || slot.started)
    }

    /// The bytes of program `space`'s memory its uid was charged for.
    pub fn charged(&self, space: AddressSpace) -> Option<u64> {
        if !self.is_program(space) {
            return None;
        }
        self.slots.get(space.slot()?).map(|slot| slot.charged)
    }

    /// Record that program `space`'s uid is charged for `bytes` of its
    /// memory (it only grows).
    pub fn set_charged(&mut self, space: AddressSpace, bytes: u64) {
        if !self.is_program(space) {
            return;
        }
        if let Some(slot) = space.slot().and_then(|index| self.slots.get_mut(index)) {
            slot.charged = slot.charged.max(bytes);
        }
    }

    /// The module of the program whose memory live `space` is.
    pub fn module(&self, space: AddressSpace) -> Option<&Arc<Vec<u8>>> {
        let slot = self.slots.get(space.slot()?)?;
        if slot.generation != space.generation() || slot.table.is_none() {
            return None;
        }
        slot.module.as_ref()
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
