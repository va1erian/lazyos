//! S6, the x86-64 address space: four levels of 512-entry tables under a
//! PML4, walked through the physical map. This is the one place that reads
//! or writes a page-table entry of a program's space; `mem` asks for pages
//! in neutral terms ([`Leaf`]) and decides policy (copy-on-write, quota,
//! frame references) itself.
//!
//! Every function takes the space's handle ([`AddressSpace`], whose
//! encoding is this backend's: `space.rs`). Its contract: the space is a
//! live one built by [`new_space`] (or the boot space) whose lower levels
//! nothing else changes for the call. Writers flush only what the walk
//! itself needs; a caller flushes the leaves it changed ([`flush`], with
//! the targets `mem::tlb` computes).

pub mod entry;
pub mod pat;
mod space;
mod tree;
mod user;
mod walk;

use crate::mem::aspace::{Leaf, MapError, Mapped, Span, Targets, Visit};
use crate::mem::PhysAddr;
use entry::{ADDR, HUGE, PRESENT, USER, WRITABLE};
use x86_64::registers::control::{Cr3, Cr3Flags};
use x86_64::structures::paging::PhysFrame;

#[cfg(lazyos_tests)]
pub use pat::is_write_combining;
pub use pat::{drop_stale_lines, set_kernel_leaf, write_combine};
pub use space::AddressSpace;
pub use tree::{clone_private, count_leaves, destroy, reclaim_empty, walk_all};
pub use user::{borrow_user, borrow_user_mut, copy_user_in, copy_user_out, load_user, store_user};
pub use walk::{chain, kernel_phys, kernel_span, missing_tables, next_populated, uncache_kernel};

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

/// A fresh space: a zeroed PML4 sharing the kernel half (the entries above
/// `layout::SHARED_WINDOW_INDEX`) with `boot`, under the next generation.
/// The private user window and the shared-buffer window start empty.
pub fn new_space(boot: AddressSpace) -> Option<AddressSpace> {
    let boot = boot.root();
    let root = crate::mem::alloc_zeroed_frame()?;
    // SAFETY: both are whole tables reached through the physical map.
    unsafe {
        let kernel = table(boot);
        let fresh = table(root);
        for i in super::layout::SHARED_WINDOW_INDEX + 1..ENTRIES {
            fresh.add(i).write_volatile(kernel.add(i).read_volatile());
        }
    }
    Some(AddressSpace::fresh(root))
}

/// `space`'s top-level table, for the suite's raw walks of x86-64 entries.
#[cfg(lazyos_tests)]
pub fn root_for_test(space: AddressSpace) -> PhysAddr {
    space.root()
}

/// Give back `space`'s top-level table frame, the last part of a teardown
/// ([`destroy`] took the rest); true when the frame reached the pool.
///
/// # Safety
/// [`destroy`] ran on `space`, no CPU runs on it and nothing will use it
/// again.
pub unsafe fn free_root(space: AddressSpace) -> bool {
    crate::mem::release_frame(space.root()) == crate::mem::Release::Pooled
}

/// Load `space` on this CPU.
///
/// # Safety
/// `space` must be live, with a kernel half that matches the boot space's.
pub unsafe fn activate(space: AddressSpace) {
    Cr3::write(
        PhysFrame::containing_address(space.root().into()),
        Cr3Flags::empty(),
    );
}

/// The table loaded on this CPU, as a kernel space (generation 0): what the
/// boot runs on before anything published a space.
pub fn loaded() -> AddressSpace {
    AddressSpace::from_root(active_root())
}

/// Whether `space`'s tables are the ones loaded on this CPU (the suite's
/// check that the published space is the loaded one).
#[cfg(lazyos_tests)]
pub fn is_loaded(space: AddressSpace) -> bool {
    space.root() == active_root()
}

/// Prepare paging for the kernel's own mappings, once at boot before the
/// first mapping a program asks for: x86-64 turns on `EFER.NXE`, since
/// `mem::aspace::Prot` maps a non-executable page with the NX bit, which is
/// reserved (and faults on every access) while `NXE` is off. Long mode on
/// every CPU we target (and QEMU) supports no-execute.
pub fn init_paging() {
    // SAFETY: runs once at boot before any other CPU state depends on EFER.
    unsafe {
        use x86_64::registers::model_specific::{Efer, EferFlags};
        Efer::update(|flags| flags.insert(EferFlags::NO_EXECUTE_ENABLE));
    }
}

/// The root table loaded on this CPU (`mem::kernel_table`'s raw walkers).
pub fn active_root() -> PhysAddr {
    Cr3::read().0.start_address().into()
}

/// Drop this CPU's cached translation of `va`.
#[inline(always)]
fn invalidate(va: u64) {
    x86_64::instructions::tlb::flush(x86_64::VirtAddr::new(va));
}

/// Drop every cached translation of this CPU (the kernel half's too).
#[inline(always)]
fn invalidate_all() {
    x86_64::instructions::tlb::flush_all();
}

/// Whether one frame may be mapped at two places, in one space or in two
/// (rule 2 of docs/arch-abstraction-plan.md): what a shared buffer, a
/// copy-on-write `fork` and a shared file map are made of. Page tables
/// can; a WebAssembly memory, where a byte lives at one address of one
/// memory, cannot (5.3, item 1).
pub const ALIASED_MAPPINGS: bool = true;

/// Make sure `space`'s private memory reaches `end`, the heap's new break
/// (`sbrk`): nothing to do where the pages are filled on first touch from
/// the heap's VMA, as here. A WebAssembly program's memory must be grown
/// by its host first (`arch::wasm::aspace::program`).
#[inline(always)]
pub fn grow_private(_space: AddressSpace, _end: u64) -> bool {
    true
}

/// Whether `space`'s memory is grown by its program itself, so copies go
/// at its end ([`append_private`]): never here, a page table has no end.
#[inline(always)]
pub fn grows_itself(_space: AddressSpace) -> bool {
    false
}

/// Grow `space` at its end for a copy of `len` bytes: never here
/// ([`grows_itself`] is false).
#[inline(always)]
pub fn append_private(_space: AddressSpace, _len: u64) -> Option<(u64, u64)> {
    None
}

/// Whether a missing page of `space` may be filled from the kernel's frames
/// on first touch: always here. A WebAssembly program's pages are its own
/// memory's, never a kernel frame (`arch::wasm::aspace::program`).
#[inline(always)]
pub fn fills_on_demand(_space: AddressSpace) -> bool {
    true
}

/// Whether [`grow_private`] charges the quota itself: never here, `sbrk`
/// charges the heap's growth.
#[inline(always)]
pub fn charges_private_growth(_space: AddressSpace) -> bool {
    false
}

/// Whether [`flush`] drops only the space it names. Without PCID it does
/// not (a CPU caches only the space it runs, and a shootdown reaches it
/// whatever it runs), so a caller changing several spaces may send one
/// flush for all of them (`mem::filemap::write_protect`). A backend with
/// ASIDs or PCIDs sets it and gets one flush per space.
pub const FLUSH_NAMES_SPACE: bool = false;

/// Whether kernel addresses are a fixed view of memory that nothing maps
/// (WebAssembly's one linear memory). Here the kernel half is page tables,
/// and `mem::map_kernel_range` maps fresh frames into it.
pub const KERNEL_FIXED: bool = false;

/// How many of `pages` pages at `start` a fixed kernel view backs: never
/// called where [`KERNEL_FIXED`] is false.
#[inline(always)]
pub fn fixed_kernel_pages(_start: u64, _pages: u64) -> u64 {
    0
}

/// S6's flush: drop `span` of `space` from the TLBs of `targets`. This CPU
/// (`targets.here`) invalidates first, page by page or (past
/// `mem::tlb::FLUSH_ALL_ABOVE` pages, never truncating) whole; the others
/// get a shootdown and are waited for (`arch::mp::shootdown`). Without
/// PCID a CPU caches only the space it runs, so `space` picks nothing more
/// here: `invlpg` and the `CR3` reload act on the running one.
#[inline(always)]
pub fn flush(space: AddressSpace, span: Span, targets: Targets) {
    let _ = space;
    if targets.here {
        match span {
            Span::Pages { va, pages } if pages <= crate::mem::tlb::FLUSH_ALL_ABOVE => {
                for page in 0..pages {
                    invalidate(va + page * crate::mem::PAGE_SIZE);
                }
            }
            _ => invalidate_all(),
        }
    }
    if targets.others != 0 {
        // The mailbox's "everything" is address 0 and no pages.
        let (va, pages) = match span {
            Span::Pages { va, pages } => (va, pages),
            Span::All => (0, 0),
        };
        super::mp::shootdown_others(va, pages, targets.others);
    }
}

/// Map `leaf` at `va` (a 4 KiB page), building the tables on the way. Every
/// table above a leaf is writable, and user-accessible for a user leaf: the
/// leaf alone decides what the page allows. A parent built read-only would
/// keep a later in-place loosening of the leaf (`cow_resolve`, `mprotect`)
/// from taking effect (issue #853), so an existing parent that lacks a flag
/// gets it. Each page is a poll point (`latency::window`).
pub fn map(space: AddressSpace, va: u64, leaf: &Leaf) -> Result<(), MapError> {
    let root = space.root();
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
    invalidate(va);
    Ok(())
}

/// The page mapping `va`, if one is present. `prot.user` holds only if
/// every level of the walk lets the program in; huge pages are reported
/// with their size.
#[inline]
pub fn query(space: AddressSpace, va: u64) -> Option<Mapped> {
    let root = space.root();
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
#[inline]
pub fn leaf(space: AddressSpace, va: u64) -> Option<Leaf> {
    let root = space.root();
    // SAFETY: `slot` only walks present, non-huge levels of `root`.
    let slot = unsafe { walk::slot(root, va) }?;
    // SAFETY: `slot` is a present leaf entry of `root`.
    Some(entry::decode(unsafe { slot.read_volatile() }))
}

/// Replace the present 4 KiB leaf at `va` in place. Returns the old leaf,
/// or `None` (nothing written) when no such leaf is there.
#[inline]
pub fn set(space: AddressSpace, va: u64, leaf: &Leaf) -> Option<Leaf> {
    let root = space.root();
    // SAFETY: `slot` only walks present, non-huge levels of `root`.
    let slot = unsafe { walk::slot(root, va) }?;
    // SAFETY: `slot` is a present leaf entry of `root`.
    unsafe { Some(walk::replace(root, va, slot, leaf)) }
}

/// Unmap the present 4 KiB leaf at `va`, returning it.
#[inline]
pub fn clear(space: AddressSpace, va: u64) -> Option<Leaf> {
    let root = space.root();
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
    space: AddressSpace,
    start: u64,
    end: u64,
    mut visit: impl FnMut(u64, Leaf) -> Visit,
) {
    let root = space.root();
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
                    invalidate(va);
                },
                // SAFETY: as above.
                Visit::Clear => unsafe {
                    slot.write_volatile(0);
                    invalidate(va);
                },
            }
        }
        va += crate::mem::PAGE_SIZE;
    }
}
