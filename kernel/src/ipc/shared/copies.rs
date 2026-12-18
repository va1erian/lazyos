//! A buffer as a copy per mapper (docs/arch-abstraction-plan.md 5.3,
//! decision 1), where one frame cannot be mapped twice
//! (`mem::ALIASED_MAPPINGS` false): a WebAssembly program's memory is its
//! own, so no frame of the kernel's can be one of its pages. There a
//! mapping is a copy of the buffer's bytes inside the program's memory, at
//! a range taken from its heap break, and the buffer's frames stay the
//! canonical bytes: references, quota, transfers and the wire are as on a
//! machine that maps the frames.
//!
//! **When the copies meet.** One Worker runs at a time and a program leaves
//! the CPU only inside the kernel (`arch/wasm/threads.rs`), so between the
//! moment a program returns from a call and the moment it makes the next,
//! nothing else runs. The copies are therefore kept exact at those two
//! points: what a program wrote in its copies becomes the buffer's bytes
//! when it enters the kernel ([`enter_program`]), and what any other mapper
//! changed is in its copies before it returns to its code
//! ([`leave_program`]). A ring both sides read without a call (`eventring`)
//! then behaves as on shared frames: the consumer's arm-then-look-again and
//! the producer's write-then-look-at-armed each run while the other side
//! is parked in the kernel. Parallel Workers, or a program that keeps
//! running while it lost the CPU, need a merge instead (plan 5.3, open
//! question 2).
//!
//! Only copies write a buffer that has a copy: a write made straight to
//! the frames (a space that maps them, which on this machine is one with
//! no program, or a device's DMA) marks no copy stale, and the next push
//! of a copy that does not hold it puts the old bytes back. No such writer
//! exists here: every task's space with a mapping runs a program, and no
//! device writes memory (WA3 brings devices).
//!
//! A copy's range is never given back to the heap (a program's memory never
//! shrinks): a closed copy leaves a spare range its space's next copy
//! reuses. Only the program's own Worker touches its memory, so every copy
//! is made and filled in that task's calls; teardown off that Worker only
//! drops records.

use super::*;
use core::sync::atomic::AtomicUsize;

/// One mapper's copy of buffer `object`: `len` bytes at `va` of the
/// program memory `table` names.
struct Replica {
    object: u64,
    table: u64,
    va: u64,
    len: u64,
    /// The buffer's bytes changed since this copy last took them (or it
    /// never took them): fill it before its program runs again.
    stale: bool,
}

/// A range a closed copy left in its program's memory.
struct Spare {
    table: u64,
    va: u64,
    len: u64,
}

/// The copies and spare ranges, kept in the registry under its lock (no
/// lock of their own: one taken under the registry's would put the mask
/// back on its release, and a tick then taken would hand the CPU over with
/// the registry held).
pub(super) struct Copies {
    live: Vec<Replica>,
    spare: Vec<Spare>,
}

impl Default for Copies {
    fn default() -> Copies {
        Copies::new()
    }
}

/// `live.len()`: the gate's way past an empty table without a lock.
static LIVE: AtomicUsize = AtomicUsize::new(0);

impl Copies {
    pub(super) const fn new() -> Copies {
        Copies {
            live: Vec::new(),
            spare: Vec::new(),
        }
    }

    /// First fit among `table`'s spare ranges, the rest of a longer one
    /// kept.
    fn take_spare(&mut self, table: u64, len: u64) -> Option<u64> {
        let index = self
            .spare
            .iter()
            .position(|spare| spare.table == table && spare.len >= len)?;
        let spare = &mut self.spare[index];
        let va = spare.va;
        spare.va += len;
        spare.len -= len;
        if spare.len == 0 {
            self.spare.remove(index);
        }
        Some(va)
    }

    /// Give back a range [`place`] handed out that no copy took.
    pub(super) fn give_back(&mut self, table: u64, va: u64, len: u64) {
        self.spare.push(Spare { table, va, len });
    }

    /// Record the copy of buffer `object` at `va` of `table`, filled before
    /// its program next runs.
    pub(super) fn add(&mut self, object: u64, table: u64, va: u64, len: u64) {
        self.live.push(Replica {
            object,
            table,
            va,
            len,
            stale: true,
        });
        LIVE.store(self.live.len(), Ordering::Relaxed);
    }

    /// Drop the copy at `va` of `table`, its range kept as a spare; false
    /// when no copy is there (the mapping maps frames).
    pub(super) fn release(&mut self, table: u64, va: u64) -> bool {
        let Some(index) = self
            .live
            .iter()
            .position(|copy| copy.table == table && copy.va == va)
        else {
            return false;
        };
        let copy = self.live.swap_remove(index);
        LIVE.store(self.live.len(), Ordering::Relaxed);
        self.give_back(table, va, copy.len);
        true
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
/// a spare one, or the heap break moved past a fresh one (the memory grown
/// and charged as `sbrk` grows it). `None` when the memory cannot grow.
/// Called with no lock held: it takes the registry's, then the task
/// table's.
pub(super) fn place(space: AddressSpace, len: u64) -> Option<u64> {
    if let Some(va) = REGISTRY.lock().copies.take_spare(space.raw(), len) {
        return Some(va);
    }
    let start = task::heap_break().checked_next_multiple_of(PAGE_SIZE)?;
    let end = start.checked_add(len)?;
    if end > crate::process::NATIVE_HEAP_LIMIT || !crate::arch::aspace::grow_private(space, end) {
        return None;
    }
    task::set_heap_break(end);
    Some(start)
}

/// Give back a range [`place`] handed out, with no lock held.
pub(super) fn give_back(table: u64, va: u64, len: u64) {
    REGISTRY.lock().copies.give_back(table, va, len);
}

/// Whether the program of `space` must leave the CPU only inside the
/// kernel (`arch::wasm::preempt`): it holds a copy, or the registry is
/// held, so that cannot be told (the deadline timer, which asks, must not
/// wait for a lock).
#[cfg(target_arch = "wasm32")]
pub fn pins_to_gate(space: AddressSpace) -> bool {
    if LIVE.load(Ordering::Relaxed) == 0 {
        return false;
    }
    REGISTRY.try_lock().is_none_or(|registry| {
        registry
            .copies
            .live
            .iter()
            .any(|copy| copy.table == space.raw())
    })
}

/// The program of `space` enters the kernel on its own Worker: what it
/// wrote in its copies since it last left becomes the buffers' bytes, and
/// every other copy of a buffer that changed is marked to be filled.
#[cfg(target_arch = "wasm32")]
pub fn enter_program(space: AddressSpace) {
    if LIVE.load(Ordering::Relaxed) == 0 {
        return;
    }
    // A stale copy holds nothing its program wrote: it never took the
    // bytes it would overwrite.
    let work = of_space(space, false);
    let mut page = alloc::vec![0u8; PAGE_SIZE as usize];
    let changed: Vec<(u64, u64)> = work
        .into_iter()
        .filter(|(_, va, frames)| push(*va, frames, &mut page))
        .map(|(object, va, _)| (object, va))
        .collect();
    if changed.is_empty() {
        return;
    }
    let mut registry = REGISTRY.lock();
    for copy in registry.copies.live.iter_mut() {
        let other = |&(object, va): &(u64, u64)| {
            copy.object == object && (copy.table != space.raw() || copy.va != va)
        };
        if changed.iter().any(other) {
            copy.stale = true;
        }
    }
}

/// The program of `space` returns to its code on its own Worker: its
/// copies of buffers another mapper changed (or never filled) take the
/// buffers' bytes now.
#[cfg(target_arch = "wasm32")]
pub fn leave_program(space: AddressSpace) {
    if LIVE.load(Ordering::Relaxed) == 0 {
        return;
    }
    for (_, va, frames) in of_space(space, true) {
        pull(va, &frames);
    }
}

/// `space`'s copies that are `stale` (each marked fresh, as it is about to
/// be filled) or not: each one's buffer, address and frames. The copying
/// runs after the locks are let go (it passes poll points); the frames stay
/// the buffer's meanwhile, since the task running now holds the handle
/// behind each of its copies, and only its own call could close it.
#[cfg(target_arch = "wasm32")]
fn of_space(space: AddressSpace, stale: bool) -> Vec<(u64, u64, Vec<PhysAddr>)> {
    // No tick may be taken under the registry's lock (a spin lock): it
    // would hand the CPU to a Worker that wants it.
    assert!(
        !crate::arch::irq::enabled(),
        "buffer copies synced with the mask open"
    );
    let mut guard = REGISTRY.lock();
    let Registry {
        buffers, copies, ..
    } = &mut *guard;
    let mut work = Vec::new();
    for copy in copies.live.iter_mut() {
        if copy.table != space.raw() || copy.stale != stale {
            continue;
        }
        copy.stale = false;
        if let Some(buffer) = buffers.iter().find(|b| b.object_id == copy.object) {
            work.push((copy.object, copy.va, buffer.frames.clone()));
        }
    }
    work
}

/// Run `f` on the bytes of `frame`, a frame of a buffer the running task
/// maps (see [`of_space`]).
#[cfg(target_arch = "wasm32")]
fn with_frame<R>(frame: PhysAddr, f: impl FnOnce(&mut [u8]) -> R) -> R {
    let len = PAGE_SIZE as usize;
    // SAFETY: `frame` is one of the frames of a buffer the running task
    // holds a handle to, so the buffer's references keep it for the whole
    // call; the slice lives only inside it, and nothing else touches the
    // frame meanwhile (one Worker runs kernel code, the mask is closed, and
    // the frame is in no table on this machine).
    let bytes = unsafe { core::slice::from_raw_parts_mut(mem::phys_view(frame, len), len) };
    f(bytes)
}

/// Copy the program's copy at `va` into `frames`, page by page through
/// `page`; whether a byte changed.
#[cfg(target_arch = "wasm32")]
fn push(va: u64, frames: &[PhysAddr], page: &mut [u8]) -> bool {
    let mut changed = false;
    for (index, frame) in frames.iter().enumerate() {
        let at = va + index as u64 * PAGE_SIZE;
        // The range is the program's own, placed by `place` in a memory
        // that never shrinks: a refusal is a kernel bug.
        if crate::user_ptr::try_copy_from(at, page).is_err() {
            panic!("a buffer copy at {at:#x} left its program's memory");
        }
        changed |= with_frame(*frame, |bytes| {
            let differs = bytes != &*page;
            if differs {
                bytes.copy_from_slice(page);
            }
            differs
        });
    }
    changed
}

/// Copy `frames` into the program's copy at `va`.
#[cfg(target_arch = "wasm32")]
fn pull(va: u64, frames: &[PhysAddr]) {
    for (index, frame) in frames.iter().enumerate() {
        let at = va + index as u64 * PAGE_SIZE;
        if with_frame(*frame, |bytes| crate::user_ptr::try_copy_to(at, bytes)).is_err() {
            panic!("a buffer copy at {at:#x} left its program's memory");
        }
    }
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

/// Copies recorded now, and spare ranges kept, for the suite.
#[cfg(lazyos_tests)]
pub fn counts() -> (usize, usize) {
    let registry = REGISTRY.lock();
    (registry.copies.live.len(), registry.copies.spare.len())
}
