//! A buffer as a copy per mapper (docs/arch-abstraction-plan.md 5.3,
//! decision 1), where one frame cannot be mapped twice
//! (`mem::ALIASED_MAPPINGS` false): a WebAssembly program's memory is its
//! own, so no frame of the kernel's can be one of its pages. There a
//! mapping is a copy of the buffer's bytes inside the program's memory, at
//! a range taken from its heap break (or, in a memory the program grows
//! itself, from its end), and the buffer's frames stay the
//! canonical bytes: references, quota, transfers and the wire are as on a
//! machine that maps the frames.
//!
//! **When the copies meet.** One Worker runs at a time, and a program that
//! holds a copy leaves the CPU only inside the kernel
//! (`arch::wasm::preempt` never takes it in its code): while its Worker
//! holds the CPU, nothing else reads or writes the buffer. So a copy is
//! kept exact at the handoffs of its Worker ([`sync`]): what it holds (its
//! program's writes, and the kernel's into it during a call) becomes the
//! buffer's bytes when the Worker gives the CPU away or the copy is closed,
//! and what any other mapper changed is in it when the Worker takes the
//! CPU back, and before its program first runs on a new copy. A call that
//! never leaves the CPU costs nothing. The threads of a WASI program share
//! one memory, so the copies are counted and synced per memory (its space),
//! on whichever thread's Worker hands the CPU over. A ring both sides read without a
//! call (`eventring`) then behaves as on shared frames: the consumer's
//! arm-then-look-again and the producer's write-then-look-at-armed each run
//! while the other side is parked in the kernel. Parallel Workers, or a
//! program that keeps running while it lost the CPU, need a merge instead
//! (plan 5.3, open question 2).
//!
//! Only copies write a buffer that has a copy: no kernel code reads or
//! writes the frames of a buffer a program maps on this machine (a device's
//! DMA would; WA3 brings devices), so the frames may lag a copy while its
//! Worker holds the CPU.
//!
//! **Where copies go.** A copy's range is never given back to the heap (a
//! program's memory never shrinks, and its allocator owns the break): a
//! closed copy leaves a spare range, merged with its neighbours, that its
//! space's next copy reuses, best fit, and one that ends at the break is
//! grown in place rather than left behind. A WASI program's libc grows its
//! memory itself (`memory.grow`), so there no break is the kernel's: a copy
//! goes at the memory's end, one host `memory.grow` atomic against the
//! program's own, the rest of its last 64 KiB page kept as a spare
//! ([`place_at_end`]). Only the program's Workers touch its memory, so
//! every copy is made in the calls of one of its tasks.

use super::*;
#[cfg(target_arch = "wasm32")]
use crate::task::MAX_TASKS;
#[cfg(target_arch = "wasm32")]
use core::sync::atomic::{AtomicBool, AtomicU32};

#[cfg(target_arch = "wasm32")]
mod sync;
#[cfg(target_arch = "wasm32")]
pub use sync::{pins_to_gate, sync_in, sync_out};

/// One mapper's copy of buffer `object`: `len` bytes at `va` of the
/// program memory `table` names, of the buffer's `frames` (a buffer's
/// frames never change; kept here, a sync looks up no buffer).
struct Replica {
    object: u64,
    table: u64,
    va: u64,
    len: u64,
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    frames: Vec<PhysAddr>,
    /// The buffer's bytes changed since this copy last took them (or it
    /// never took them): fill it before its program runs again.
    stale: bool,
}

/// A range closed copies left in their program's memory.
struct Spare {
    table: u64,
    va: u64,
    len: u64,
}

/// The copies and spare ranges, kept in the registry under its lock (no
/// lock of their own: one taken under the registry's would put the mask
/// back on its release, and a tick then taken would hand the CPU over with
/// the registry held). Spares are sorted by memory and address, and no two
/// touch.
pub(super) struct Copies {
    live: Vec<Replica>,
    spare: Vec<Spare>,
}

impl Default for Copies {
    fn default() -> Copies {
        Copies::new()
    }
}

/// Words kept per program memory, by its space's slot (`tables_id() - 1`):
/// one per task and the boot space's, and one spare. A memory is every
/// thread's of its program (stage WA4b), so its copies are kept exact at
/// the handoffs of any of them. Only where copies exist: elsewhere no copy
/// is ever recorded (`is_copy_space` is false), and the words would be dead.
#[cfg(target_arch = "wasm32")]
const SPACE_WORDS: usize = MAX_TASKS + 2;
/// Per program memory: the copies in it, so a task whose memory holds none
/// passes every sync without the registry's lock (and the deadline timer
/// can ask without waiting for it).
#[cfg(target_arch = "wasm32")]
static HELD: [AtomicU32; SPACE_WORDS] = [const { AtomicU32::new(0) }; SPACE_WORDS];
/// Per program memory: whether one of its copies is to be filled.
#[cfg(target_arch = "wasm32")]
static STALE: [AtomicBool; SPACE_WORDS] = [const { AtomicBool::new(false) }; SPACE_WORDS];

/// The word index of the memory `table` names; `None` past the words, a
/// memory every check then treats as holding copies, stale ones too (the
/// slow path, always right).
#[cfg(target_arch = "wasm32")]
fn word_of(table: u64) -> Option<usize> {
    let id = AddressSpace::from_raw(table).tables_id().checked_sub(1)?;
    usize::try_from(id)
        .ok()
        .filter(|&index| index < SPACE_WORDS)
}

/// Whether `table`'s memory may hold a copy.
#[cfg(target_arch = "wasm32")]
fn may_hold(table: u64) -> bool {
    word_of(table).is_none_or(|index| HELD[index].load(Ordering::Relaxed) != 0)
}

/// Mark `table`'s memory as holding a copy to fill.
#[cfg(target_arch = "wasm32")]
fn mark_stale(table: u64) {
    if let Some(index) = word_of(table) {
        STALE[index].store(true, Ordering::Relaxed);
    }
}

/// Whether `table`'s memory may hold a copy to fill.
#[cfg(target_arch = "wasm32")]
fn is_stale(table: u64) -> bool {
    word_of(table).is_none_or(|index| STALE[index].load(Ordering::Relaxed))
}

/// Its copies are being filled: clear the mark.
#[cfg(target_arch = "wasm32")]
fn clear_stale(table: u64) {
    if let Some(index) = word_of(table) {
        STALE[index].store(false, Ordering::Relaxed);
    }
}

/// Count a copy made (`made`) or dropped in `table`'s memory, and mark a
/// new one to be filled. Nothing where no copy is made.
fn count_copy(table: u64, made: bool) {
    #[cfg(target_arch = "wasm32")]
    if let Some(index) = word_of(table) {
        if made {
            HELD[index].fetch_add(1, Ordering::Relaxed);
            STALE[index].store(true, Ordering::Relaxed);
        } else {
            HELD[index].fetch_sub(1, Ordering::Relaxed);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (table, made);
}

impl Copies {
    pub(super) const fn new() -> Copies {
        Copies {
            live: Vec::new(),
            spare: Vec::new(),
        }
    }

    /// The smallest of `table`'s spare ranges that holds `len` bytes, the
    /// rest of it kept.
    fn take_spare(&mut self, table: u64, len: u64) -> Option<u64> {
        let index = (0..self.spare.len())
            .filter(|&at| self.spare[at].table == table && self.spare[at].len >= len)
            .min_by_key(|&at| self.spare[at].len)?;
        let spare = &mut self.spare[index];
        let va = spare.va;
        spare.va += len;
        spare.len -= len;
        if spare.len == 0 {
            self.spare.remove(index);
        }
        Some(va)
    }

    /// Take `table`'s spare range that ends at `end` (the heap break), if
    /// there is one: its start.
    fn take_tail(&mut self, table: u64, end: u64) -> Option<u64> {
        let index = self
            .spare
            .iter()
            .position(|spare| spare.table == table && spare.va + spare.len == end)?;
        Some(self.spare.remove(index).va)
    }

    /// Give back a range of `table` no copy holds now, merged with the
    /// spare ranges it touches.
    pub(super) fn give_back(&mut self, table: u64, va: u64, len: u64) {
        let at = self
            .spare
            .partition_point(|spare| (spare.table, spare.va) < (table, va));
        let mut range = Spare { table, va, len };
        if let Some(next) = self.spare.get(at) {
            if next.table == table && va + len == next.va {
                range.len += next.len;
                self.spare.remove(at);
            }
        }
        if let Some(previous) = at.checked_sub(1).map(|before| &mut self.spare[before]) {
            if previous.table == table && previous.va + previous.len == va {
                previous.len += range.len;
                return;
            }
        }
        self.spare.insert(at, range);
    }

    /// Record a copy of buffer `object` (its `frames`) at `va` of `table`,
    /// filled before its program next runs.
    pub(super) fn add(
        &mut self,
        object: u64,
        table: u64,
        va: u64,
        len: u64,
        frames: Vec<PhysAddr>,
    ) {
        self.live.push(Replica {
            object,
            table,
            va,
            len,
            frames,
            stale: true,
        });
        count_copy(table, true);
        #[cfg(all(lazyos_tests, target_arch = "wasm32"))]
        made::note();
    }

    /// Drop the copy at `va` of `table`, its range kept as a spare; false
    /// when no copy is there (the mapping maps frames). On the Worker of
    /// the copy's program, what it holds becomes the buffer's bytes first:
    /// a program's last writes before a close or an exit are the buffer's,
    /// as on shared frames.
    pub(super) fn release(&mut self, table: u64, va: u64) -> bool {
        let Some(index) = self
            .live
            .iter()
            .position(|copy| copy.table == table && copy.va == va)
        else {
            return false;
        };
        #[cfg(target_arch = "wasm32")]
        sync::settle_closing(self, index);
        let copy = self.live.swap_remove(index);
        count_copy(copy.table, false);
        self.give_back(table, va, copy.len);
        true
    }

    /// Whether buffer `object` has a copy anywhere.
    pub(super) fn has_copy_of(&self, object: u64) -> bool {
        self.live.iter().any(|copy| copy.object == object)
    }

    /// Whether the mapping at `va` of `table` is a copy.
    pub(super) fn is_copy_at(&self, table: u64, va: u64) -> bool {
        self.live
            .iter()
            .any(|copy| copy.table == table && copy.va == va)
    }

    /// `table` is going away: its spare ranges go with it (a space handle
    /// made later may name another memory).
    pub(super) fn forget_space(&mut self, table: u64) {
        self.spare.retain(|spare| spare.table != table);
    }
}

/// Whether a buffer mapped into `space` is a copy: where frames cannot be
/// mapped twice, into a space whose pages are a memory of its own (one no
/// kernel frame is put into). Always false where they can.
#[inline(always)]
pub(super) fn is_copy_space(space: AddressSpace) -> bool {
    !mem::ALIASED_MAPPINGS && !crate::arch::aspace::fills_on_demand(space)
}

/// A range of `len` bytes for a copy in `space`, the running task's memory:
/// a spare one; else the spare that ends at the heap break, or the break
/// itself, with the break moved past it (the memory grown and charged as
/// `sbrk` grows it). `None` when the memory cannot grow. Called with no
/// lock held: it takes the registry's, then the task table's.
pub(super) fn place(space: AddressSpace, len: u64) -> Option<u64> {
    let table = space.raw();
    if crate::arch::aspace::grows_itself(space) {
        return place_at_end(space, len);
    }
    let brk = task::heap_break();
    let tail = {
        let mut registry = REGISTRY.lock();
        if let Some(va) = registry.copies.take_spare(table, len) {
            return Some(va);
        }
        registry.copies.take_tail(table, brk)
    };
    let grown = tail
        .or_else(|| brk.checked_next_multiple_of(PAGE_SIZE))
        .and_then(|start| Some((start, start.checked_add(len)?)))
        .filter(|&(_, end)| {
            end <= crate::process::NATIVE_HEAP_LIMIT
                && crate::arch::aspace::grow_private(space, end)
        });
    match grown {
        Some((start, end)) => {
            task::set_heap_break(end);
            Some(start)
        }
        None => {
            if let Some(start) = tail {
                give_back(table, start, brk - start);
            }
            None
        }
    }
}

/// [`place`] in a memory its program grows itself (a WASI program's): a
/// spare range, else the memory grown at its end, the rest of the last
/// WebAssembly page kept as a spare for the next copy. No heap break: the
/// program's libc owns every byte below the end it grew to.
fn place_at_end(space: AddressSpace, len: u64) -> Option<u64> {
    // Only a WASI program grows its memory itself, and only it has threads.
    crate::arch::exec::settle_program(space);
    let table = space.raw();
    if let Some(va) = REGISTRY.lock().copies.take_spare(table, len) {
        return Some(va);
    }
    let (start, grown) = crate::arch::aspace::append_private(space, len)?;
    let end = start.checked_add(len)?;
    if grown > len {
        give_back(table, end, grown - len);
    }
    Some(start)
}

/// Give back a range [`place`] handed out, with no lock held.
pub(super) fn give_back(table: u64, va: u64, len: u64) {
    REGISTRY.lock().copies.give_back(table, va, len);
}

/// Whether `va` holds a copy in `table`, for the suite.
#[cfg(lazyos_tests)]
pub fn is_copy(table: AddressSpace, va: u64) -> bool {
    REGISTRY
        .lock()
        .copies
        .live
        .iter()
        .any(|copy| copy.table == table.raw() && copy.va == va)
}

/// What the deadline timer had done when the last copy was made, for the
/// suite: until then it may take the program that made it.
#[cfg(all(lazyos_tests, target_arch = "wasm32"))]
pub mod made {
    use core::sync::atomic::{AtomicU64, Ordering};

    static STEPS: AtomicU64 = AtomicU64::new(0);
    static TAKES: AtomicU64 = AtomicU64::new(0);
    static AT_NS: AtomicU64 = AtomicU64::new(0);

    pub(super) fn note() {
        STEPS.store(crate::arch::preempt_steps(), Ordering::Relaxed);
        TAKES.store(crate::arch::preempt_takes(), Ordering::Relaxed);
        AT_NS.store(crate::arch::time::monotonic_ns(), Ordering::Relaxed);
    }

    /// Its steps and takes until then, and the time (`monotonic_ns`).
    pub fn last() -> (u64, u64, u64) {
        let read = |word: &AtomicU64| word.load(Ordering::Relaxed);
        (read(&STEPS), read(&TAKES), read(&AT_NS))
    }
}

/// Copies recorded now, and spare ranges kept, for the suite.
#[cfg(lazyos_tests)]
pub fn counts() -> (usize, usize) {
    let registry = REGISTRY.lock();
    (registry.copies.live.len(), registry.copies.spare.len())
}
