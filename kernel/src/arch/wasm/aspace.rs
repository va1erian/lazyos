//! S6 on WebAssembly: an address space is a table the kernel keeps itself.
//!
//! WebAssembly has no MMU, so nothing translates a user address: a space
//! is a sorted map from page address to [`Leaf`], one per handle, and the
//! kernel reads and writes a user page only through the copy seams below,
//! which look the page up and copy from its frame (a frame is bytes of the
//! kernel's linear memory, `layout`). That is rule 3 of the plan's 3.2 in
//! its plainest form: no user byte is ever reached by a pointer.
//!
//! The kernel half is not here at all: kernel addresses are a fixed view
//! of the linear memory ([`KERNEL_FIXED`]), so every kernel page is
//! "mapped" from the start and nothing can remap one. A table costs heap,
//! not frames, so [`destroy`] pools no table page and [`missing_tables`] is
//! always 0. A program's own memory (WA2b) is a separate WebAssembly
//! memory behind the same seams (`program`, docs/arch-abstraction-plan.md
//! 5.2): its space keeps an empty table, and its pages are the host's.

mod copy;
mod program;
mod spaces;

pub use copy::{borrow_user, borrow_user_mut, copy_user_in, copy_user_out, load_user, store_user};
pub use program::{
    append as append_private, attach as attach_program, charges_growth as charges_private_growth,
    grow as grow_private, grow_pages as grow_program, grows_itself, is_here as runs_here,
    kind as program_kind, settle as settle_program, start as start_program,
    threads as program_threads,
};
#[cfg(lazyos_tests)]
pub use program::{max_pages as program_max_pages, module as program_module};

use spaces::{with_space, SPACES};

use crate::mem::aspace::{Leaf, MapError, Mapped, Span, Targets, Visit};
use crate::mem::{PhysAddr, PAGE_SIZE};

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

pub use spaces::AddressSpace;

/// Whether a missing page of `space` may be filled from the kernel's frames
/// on first touch: not a program's, whose pages are its own memory's (the
/// fault is refused before a frame is taken or quota charged).
pub fn fills_on_demand(space: AddressSpace) -> bool {
    !program::is_program(space)
}

/// What [`destroy`] gave back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Destroyed {
    /// Table pages returned to the pool: none, a table is heap here.
    pub pooled: usize,
    /// Leaves still mapped in the shared-buffer window at teardown.
    pub stale_window_leaves: usize,
}

/// A byte lives at one address of one WebAssembly memory, so a frame
/// cannot be mapped twice (5.3, item 1): no copy-on-write `fork`, and a
/// shared buffer is a copy per mapper (WA2).
pub const ALIASED_MAPPINGS: bool = false;

/// Nothing caches a translation, so a flush names nothing at all.
pub const FLUSH_NAMES_SPACE: bool = true;

/// Kernel addresses are a fixed view of the linear memory: nothing maps
/// them, and the heap's range is backed from the start (`layout`).
pub const KERNEL_FIXED: bool = true;

/// How many of `pages` pages at `start` the fixed view backs: those inside
/// the heap's reserved range.
pub fn fixed_kernel_pages(start: u64, pages: u64) -> u64 {
    use super::layout::{HEAP_SPAN, HEAP_START};
    let end = HEAP_START + HEAP_SPAN;
    if start < HEAP_START || start >= end {
        return 0;
    }
    pages.min((end - start) / PAGE_SIZE)
}

/// The space this CPU runs (the boot space until a task's is activated).
static LOADED: AtomicU64 = AtomicU64::new(spaces::BOOT.raw());

/// A new program's space, empty (the kernel half is not in a table).
pub fn new_space(_boot: AddressSpace) -> Option<AddressSpace> {
    SPACES.lock().create()
}

/// Give back `space`'s handle; it names nothing from now on.
///
/// # Safety
///
/// [`destroy`] ran on `space`, and no CPU runs on it.
pub unsafe fn free_root(space: AddressSpace) -> bool {
    SPACES.lock().free(space)
}

/// Run on `space` from now on: the copy seams read its table.
///
/// # Safety
///
/// `space` must be live.
pub unsafe fn activate(space: AddressSpace) {
    LOADED.store(space.raw(), Ordering::Release);
}

/// Nothing to prepare: there is no paging hardware.
pub fn init_paging() {}

/// The table loaded on this CPU, as a number (there is no physical root).
pub fn active_root() -> PhysAddr {
    PhysAddr::new(loaded().tables_id())
}

/// The space this CPU runs now.
pub fn loaded() -> AddressSpace {
    AddressSpace::from_raw(LOADED.load(Ordering::Acquire))
}

/// Whether `space` is the one loaded on this CPU.
#[cfg(lazyos_tests)]
pub fn is_loaded(space: AddressSpace) -> bool {
    loaded() == space
}

/// Whether `va`'s kernel page is write-combining: the linear memory has no
/// memory types, so every kernel page counts as whatever was asked of it.
#[cfg(lazyos_tests)]
pub fn is_write_combining(va: u64) -> bool {
    super::layout::offset_of(va).is_some()
}

/// Nothing caches a translation: a flush has nothing to drop.
#[inline(always)]
pub fn flush(_space: AddressSpace, _span: Span, _targets: Targets) {}

/// Map `leaf` at `va`.
pub fn map(space: AddressSpace, va: u64, leaf: &Leaf) -> Result<(), MapError> {
    // The kernel half is a fixed view of the memory (`KERNEL_FIXED`): a
    // leaf there would be one `destroy` neither releases nor counts.
    assert!(
        va < crate::mem::USER_END,
        "map at kernel address {va:#x}: nothing maps the kernel half here"
    );
    // A program's pages are its own memory's: no frame of the kernel's can
    // be one of them (a fault there is refused, not filled).
    if program::is_program(space) {
        return Err(MapError::NoFrames);
    }
    with_space(space, |table| {
        let page = va & !(PAGE_SIZE - 1);
        if table.contains_key(&page) {
            return Err(MapError::Present);
        }
        table.insert(page, *leaf);
        Ok(())
    })
    .unwrap_or(Err(MapError::NoFrames))
}

/// The page mapping `va`, if one is present.
pub fn query(space: AddressSpace, va: u64) -> Option<Mapped> {
    leaf(space, va).map(|leaf| Mapped {
        leaf,
        span: PAGE_SIZE,
    })
}

/// The present leaf at `va`.
pub fn leaf(space: AddressSpace, va: u64) -> Option<Leaf> {
    if let Some(page) = program::page(space, va) {
        return page;
    }
    with_space(space, |table| table.get(&(va & !(PAGE_SIZE - 1))).copied()).flatten()
}

/// Replace the present leaf at `va`, returning the old one.
pub fn set(space: AddressSpace, va: u64, leaf: &Leaf) -> Option<Leaf> {
    with_space(space, |table| {
        let slot = table.get_mut(&(va & !(PAGE_SIZE - 1)))?;
        Some(core::mem::replace(slot, *leaf))
    })
    .flatten()
}

/// Unmap the present leaf at `va`, returning it.
pub fn clear(space: AddressSpace, va: u64) -> Option<Leaf> {
    with_space(space, |table| table.remove(&(va & !(PAGE_SIZE - 1)))).flatten()
}

/// The present leaves of `space` in `[start, end)`, in address order: a
/// copy, so a caller's closure runs with the table's lock free (it may map,
/// query or free frames).
fn leaves_in(space: AddressSpace, start: u64, end: u64) -> Vec<(u64, Leaf)> {
    if end <= start {
        return Vec::new();
    }
    with_space(space, |table| {
        table
            .range(start & !(PAGE_SIZE - 1)..end)
            .map(|(&va, &leaf)| (va, leaf))
            .collect()
    })
    .unwrap_or_default()
}

/// Visit every present leaf in `[start, end)` in address order.
pub fn for_each_leaf(
    space: AddressSpace,
    start: u64,
    end: u64,
    mut visit: impl FnMut(u64, Leaf) -> Visit,
) {
    let end = end.min(super::layout::USER_END);
    for (va, old) in leaves_in(space, start, end) {
        crate::latency::window::poll_point();
        match visit(va, old) {
            Visit::Keep => {}
            Visit::Set(new) => {
                set(space, va, &new);
            }
            Visit::Clear => {
                clear(space, va);
            }
        }
    }
}

/// Tear `space` down, handing each private leaf to `release`.
///
/// # Safety
///
/// No CPU runs on `space` and nothing maps through it any more.
pub unsafe fn destroy(
    space: AddressSpace,
    _boot: AddressSpace,
    mut release: impl FnMut(Leaf) -> bool,
) -> Destroyed {
    use super::layout::{SHARED_WINDOW, USER_TOP};
    let taken = with_space(space, core::mem::take).unwrap_or_default();
    let mut done = Destroyed::default();
    for (va, leaf) in taken {
        if va < USER_TOP {
            // `release` reports a frame that reached zero; no table page
            // is pooled here, so it does not count.
            let _ = release(leaf);
        } else if SHARED_WINDOW.contains(&va) {
            done.stale_window_leaves += 1;
        }
    }
    done
}

/// Copy `parent`'s private window into `child` (`fork`).
///
/// # Safety
///
/// `child` must be a fresh space nobody runs on.
#[allow(clippy::type_complexity)]
pub unsafe fn clone_private(
    parent: AddressSpace,
    child: AddressSpace,
    mut inherit: impl FnMut(Leaf) -> Result<Option<(Leaf, Leaf)>, ()>,
) -> Result<(), ()> {
    for (va, leaf) in leaves_in(parent, 0, super::layout::USER_TOP) {
        if let Some((mine, theirs)) = inherit(leaf)? {
            map(child, va, &mine).map_err(|_| ())?;
            set(parent, va, &theirs);
        }
    }
    Ok(())
}

/// How many leaves in `[start, end)` satisfy `wanted`.
pub fn count_leaves(
    space: AddressSpace,
    start: u64,
    end: u64,
    wanted: impl Fn(&Leaf) -> bool,
) -> u64 {
    leaves_in(space, start, end)
        .iter()
        .filter(|(_, leaf)| wanted(leaf))
        .count() as u64
}

/// No table is ever empty-but-present here: nothing to give back.
pub fn reclaim_empty(_space: AddressSpace, _start: u64, _end: u64, _flush: impl FnMut(u64)) {}

/// Visit every leaf of `space` below `end` (there are no tables to report).
pub fn walk_all(
    space: AddressSpace,
    end: u64,
    _table: impl FnMut(),
    mut leaf: impl FnMut(u64, Leaf),
) {
    for (va, found) in leaves_in(space, 0, end) {
        leaf(va, found);
    }
}

/// The next address at or after `va` that may be mapped: the next leaf,
/// or the end of the user range when none is left.
pub fn next_populated(space: AddressSpace, va: u64) -> u64 {
    use super::layout::USER_END;
    if va >= USER_END {
        return va;
    }
    let page = va & !(PAGE_SIZE - 1);
    with_space(space, |table| table.range(page..).next().map(|(&at, _)| at))
        .flatten()
        .map_or(USER_END, |at| at.max(va))
}

/// The walk for `va` as a diagnostic: the leaf's frame in the last slot.
pub fn chain(space: AddressSpace, va: u64) -> [u64; 4] {
    let frame = leaf(space, va).map_or(0, |leaf| leaf.frame.as_u64() | 1);
    [0, 0, 0, frame]
}

/// A mapping never needs a table built first.
pub fn missing_tables(_space: AddressSpace, _va: u64) -> u64 {
    0
}

/// The physical address behind the kernel address `va`: the byte of the
/// linear memory it names, whether given as a kernel address or as the
/// pointer Rust holds for it.
pub fn kernel_phys(va: u64) -> Option<PhysAddr> {
    use super::layout::{offset_of, MEMORY_BYTES};
    if va < MEMORY_BYTES {
        return Some(PhysAddr::new(va));
    }
    offset_of(va).map(|offset| PhysAddr::new(offset as u64))
}

/// Kernel pages cannot be remapped: the view is fixed.
pub fn set_kernel_leaf(_va: u64, _leaf: &Leaf) -> Result<(), &'static str> {
    Err("the kernel's memory is a fixed view on WebAssembly")
}

/// Every kernel address in the memory is mapped by one page.
pub fn kernel_span(va: u64) -> Option<u64> {
    kernel_phys(va).map(|_| PAGE_SIZE)
}

/// There are no caches to bypass: done, one page.
pub fn uncache_kernel(va: u64) -> Option<u64> {
    kernel_span(va)
}

/// There are no memory types: every page of the range counts as retyped
/// (the count is in pages, as the x86-64 backend's).
pub fn write_combine(_va: u64, len: u64) -> Result<u64, &'static str> {
    Ok(len.div_ceil(crate::mem::PAGE_SIZE))
}

/// No cache lines exist to drop.
pub fn drop_stale_lines() {}
