//! S6, the x86-64 address space: four levels of 512-entry tables under a
//! PML4, walked through the physical map. This is the one place that reads
//! or writes a page-table entry of a program's space; `mem` asks for pages
//! in neutral terms ([`Leaf`]) and decides policy (copy-on-write, quota,
//! frame references) itself.
//!
//! Every function takes the space's root table. Its contract: the root is a
//! live table built by [`new_root`] (or the boot table) whose lower levels
//! nothing else changes for the call. Writers flush only what the walk
//! itself needs; a caller flushes the leaves it changed (`mem::tlb`).

pub mod entry;
pub mod pat;
mod tree;
mod user;
mod walk;

use crate::mem::aspace::{Leaf, MapError, Mapped, Visit};
use crate::mem::PhysAddr;
use entry::{ADDR, HUGE, PRESENT, USER, WRITABLE};
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::PhysFrame;

#[cfg(lazyos_tests)]
pub use pat::is_write_combining;
pub use pat::{drop_stale_lines, leaf_4k, write_combine};
pub use tree::{clone_private, count_leaves, destroy, reclaim_empty, walk_all};
pub use user::{borrow_user, borrow_user_mut, copy_user_in, copy_user_out, load_user, store_user};
pub use walk::{chain, kernel_span, missing_tables, next_populated, uncache_kernel};

/// Linear-address shift of each level's index, PML4 first.
const SHIFTS: [u64; 4] = [39, 30, 21, 12];

/// Entries of one table.
const ENTRIES: usize = 512;

/// View the table at `phys` as its 512 entries.
///
/// # Safety
/// `phys` must be a page reachable through the physical map, and the caller
/// stays within its 512 entries.
#[inline]
unsafe fn table(phys: PhysAddr) -> *mut u64 {
    crate::mem::phys_view(phys, crate::mem::PAGE_SIZE as usize).cast::<u64>()
}

/// Entry `index` of the table at `phys`.
///
/// # Safety
/// As [`table`], with `index < 512`.
#[inline]
pub unsafe fn read(phys: PhysAddr, index: usize) -> u64 {
    table(phys).add(index).read_volatile()
}

/// The index `va` selects at the level with `shift`.
#[inline]
const fn index(va: u64, shift: u64) -> usize {
    ((va >> shift) & 0x1ff) as usize
}

/// The table a present, non-huge entry names.
#[inline]
const fn next(entry: u64) -> PhysAddr {
    PhysAddr::new(entry & ADDR)
}

/// A fresh root: a zeroed PML4 sharing the kernel half (the entries above
/// `layout::SHARED_WINDOW_INDEX`) with `boot`. The private user window and
/// the shared-buffer window start empty.
pub fn new_root(boot: PhysAddr) -> Option<PhysAddr> {
    let root = crate::mem::alloc_zeroed_frame()?;
    // SAFETY: both are whole tables reached through the physical map.
    unsafe {
        let kernel = table(boot);
        let fresh = table(root);
        for i in super::layout::SHARED_WINDOW_INDEX + 1..ENTRIES {
            fresh.add(i).write_volatile(kernel.add(i).read_volatile());
        }
    }
    Some(root)
}

/// Load `root` on this CPU.
///
/// # Safety
/// `root` must be a live table whose kernel half matches the boot table's.
pub unsafe fn activate(root: PhysAddr) {
    Cr3::write(
        PhysFrame::containing_address(root.into()),
        Cr3Flags::empty(),
    );
}

/// The root loaded on this CPU.
pub fn active_root() -> PhysAddr {
    Cr3::read().0.start_address().into()
}

/// Drop this CPU's cached translation of `va`.
#[inline]
pub fn flush(va: u64) {
    x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(va));
}

/// Drop every cached translation of this CPU (the kernel half's too).
#[inline]
pub fn flush_all() {
    x86_64::instructions::tlb::flush_all();
}

/// Map `leaf` at `va` (a 4 KiB page), building the tables on the way. Every
/// table above a leaf is writable, and user-accessible for a user leaf: the
/// leaf alone decides what the page allows. A parent built read-only would
/// keep a later in-place loosening of the leaf (`cow_resolve`, `mprotect`)
/// from taking effect (issue #853), so an existing parent that lacks a flag
/// gets it. Each page is a poll point (`latency::window`).
pub fn map(root: PhysAddr, va: u64, leaf: &Leaf) -> Result<(), MapError> {
    crate::latency::window::poll_point();
    let parents = PRESENT | WRITABLE | if leaf.prot.user { USER } else { 0 };
    let mut phys = root;
    for shift in [39, 30, 21] {
        // SAFETY: `phys` is `root` or a table a present entry named.
        let slot = unsafe { table(phys).add(index(va, shift)) };
        // SAFETY: as above.
        let mut value = unsafe { slot.read_volatile() };
        if value & PRESENT == 0 {
            let fresh = crate::mem::alloc_zeroed_frame().ok_or(MapError::NoFrames)?;
            value = fresh.as_u64() | parents;
            // SAFETY: as above.
            unsafe { slot.write_volatile(value) };
        } else if shift != 39 && value & HUGE != 0 {
            return Err(MapError::Huge);
        } else if value & parents != parents {
            value |= parents;
            // SAFETY: as above.
            unsafe { slot.write_volatile(value) };
        }
        phys = next(value);
    }
    // SAFETY: `phys` is the page table the walk reached.
    let slot = unsafe { table(phys).add(index(va, 12)) };
    // SAFETY: as above.
    if unsafe { slot.read_volatile() } != 0 {
        return Err(MapError::Present);
    }
    // SAFETY: as above.
    unsafe { slot.write_volatile(entry::encode(leaf)) };
    flush(va);
    Ok(())
}

/// The page mapping `va`, if one is present. `prot.user` holds only if
/// every level of the walk lets the program in; huge pages are reported
/// with their size.
#[inline]
pub fn query(root: PhysAddr, va: u64) -> Option<Mapped> {
    let mut phys = root;
    let mut user = true;
    for (level, shift) in SHIFTS.into_iter().enumerate() {
        // SAFETY: `phys` is `root` or a table a present entry named.
        let value = unsafe { read(phys, index(va, shift)) };
        if value & PRESENT == 0 {
            return None;
        }
        user &= value & USER != 0;
        let huge = level > 0 && shift > 12 && value & HUGE != 0;
        if shift == 12 || huge {
            let mut leaf = entry::decode_at(value, huge);
            leaf.prot.user = user;
            return Some(Mapped {
                leaf,
                span: 1 << shift,
            });
        }
        phys = next(value);
    }
    None
}

/// The present 4 KiB leaf at `va`, as its own entry says (no huge page, and
/// `prot.user` from the leaf alone).
pub fn leaf(root: PhysAddr, va: u64) -> Option<Leaf> {
    // SAFETY: `slot` only walks present, non-huge levels of `root`.
    let slot = unsafe { walk::slot(root, va) }?;
    // SAFETY: `slot` is a present leaf entry of `root`.
    Some(entry::decode(unsafe { slot.read_volatile() }))
}

/// The entry of the present 4 KiB leaf at `va`, so the suite can change one
/// behind the TLB's back (a stale-entry control).
#[cfg(lazyos_tests)]
pub fn leaf_slot_for_test(root: PhysAddr, va: u64) -> Option<*mut u64> {
    // SAFETY: `slot` only walks present, non-huge levels of `root`.
    unsafe { walk::slot(root, va) }
}

/// Replace the present 4 KiB leaf at `va` in place. Returns the old leaf,
/// or `None` (nothing written) when no such leaf is there.
pub fn set(root: PhysAddr, va: u64, leaf: &Leaf) -> Option<Leaf> {
    // SAFETY: `slot` only walks present, non-huge levels of `root`.
    let slot = unsafe { walk::slot(root, va) }?;
    // SAFETY: `slot` is a present leaf entry of `root`.
    unsafe { Some(walk::replace(root, va, slot, leaf)) }
}

/// Unmap the present 4 KiB leaf at `va`, returning it.
pub fn clear(root: PhysAddr, va: u64) -> Option<Leaf> {
    // SAFETY: `slot` only walks present, non-huge levels of `root`.
    let slot = unsafe { walk::slot(root, va) }?;
    // SAFETY: `slot` is a present leaf entry of `root`.
    unsafe {
        let old = slot.read_volatile();
        slot.write_volatile(0);
        Some(entry::decode(old))
    }
}

/// Visit every present 4 KiB leaf in `[start, end)` (clipped to the lower
/// half) in address order and do what `visit` says with it. Absent upper
/// levels are skipped whole, so a mostly empty range costs a few reads; each
/// page is a poll point. A leaf set or cleared is flushed from this CPU's TLB
/// after the write; the other CPUs are the caller's (`mem::tlb::Batch::cover`).
pub fn for_each_leaf(
    root: PhysAddr,
    start: u64,
    end: u64,
    mut visit: impl FnMut(u64, Leaf) -> Visit,
) {
    let mut va = start & !(crate::mem::PAGE_SIZE - 1);
    let end = end.min(super::layout::USER_END);
    while va < end {
        crate::latency::window::poll_point();
        // SAFETY: `root` is live and `va < USER_END`.
        let skip = unsafe { walk::skip_absent(root, va) };
        if skip != va {
            va = skip;
            continue;
        }
        // SAFETY: `slot` only walks present, non-huge levels of `root`.
        if let Some(slot) = unsafe { walk::slot(root, va) } {
            // SAFETY: `slot` is a present leaf entry of `root`.
            let old = unsafe { slot.read_volatile() };
            match visit(va, entry::decode(old)) {
                Visit::Keep => {}
                // SAFETY: as above.
                Visit::Set(leaf) => unsafe {
                    walk::replace(root, va, slot, &leaf);
                    flush(va);
                },
                // SAFETY: as above.
                Visit::Clear => unsafe {
                    slot.write_volatile(0);
                    flush(va);
                },
            }
        }
        va += crate::mem::PAGE_SIZE;
    }
}
