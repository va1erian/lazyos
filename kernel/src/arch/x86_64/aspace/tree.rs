//! Whole-tree walks: teardown, the copy `fork` makes, leaf counts and the
//! release of tables a range no longer uses. Each table is a poll point
//! (`latency::window`): a large space is thousands of them.

use super::entry::{self, HUGE, PRESENT};
use super::AddressSpace;
use super::{index, next, read, table, ENTRIES};
use crate::arch::layout::{SHARED_WINDOW_INDEX, USER_PML4_ENTRIES};
use crate::mem::aspace::Leaf;
use crate::mem::PhysAddr;

/// What tearing a space's tables down gave back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Destroyed {
    /// Table frames (and leaves `release` reported) that reached reference
    /// count zero.
    pub pooled: usize,
    /// Present leaves left in the shared-buffer window, whose frames belong
    /// to the buffer registry and are not released here.
    pub stale_window_leaves: usize,
}

/// Free every table of `space`'s user half (the root itself excepted): each
/// present leaf of the private window goes to `release`, which says whether
/// its frame reached zero; the shared-buffer window's tables are freed with
/// their leaves untouched, unless they are `boot`'s own.
///
/// # Safety
/// `space` is live, no CPU runs on it and no other space shares its tables.
pub unsafe fn destroy(
    space: AddressSpace,
    boot: AddressSpace,
    mut release: impl FnMut(Leaf) -> bool,
) -> Destroyed {
    let (root, boot) = (space.root(), boot.root());
    let mut done = Destroyed::default();
    for slot in 0..USER_PML4_ENTRIES {
        let value = read(root, slot);
        if value & PRESENT != 0 {
            done.pooled += free_level(next(value), 3, &mut release);
        }
    }
    let window = read(root, SHARED_WINDOW_INDEX);
    let shared = read(boot, SHARED_WINDOW_INDEX);
    if window & PRESENT != 0 && next(window) != next(shared) {
        done.stale_window_leaves = free_window(next(window));
    }
    done
}

/// Free the tables below `phys` (a table of `level`, 3 = PDPT .. 1 = PT)
/// and `phys` itself, handing each leaf to `release`. Returns the frames
/// that reached zero.
unsafe fn free_level(phys: PhysAddr, level: u8, release: &mut impl FnMut(Leaf) -> bool) -> usize {
    crate::latency::window::poll_point();
    let mut pooled = 0;
    for slot in 0..ENTRIES {
        let value = read(phys, slot);
        if value & PRESENT == 0 {
            continue;
        }
        if level == 1 {
            pooled += usize::from(release(entry::decode(value)));
        } else if value & HUGE == 0 {
            pooled += free_level(next(value), level - 1, release);
        } else {
            crate::serial_println!("mem: ignoring huge page at {:#x}", value & entry::ADDR);
        }
    }
    pooled + usize::from(crate::mem::release_frame(phys) == crate::mem::Release::Pooled)
}

/// Free the shared-buffer window's tables below the PDPT `pdpt`, the PDPT
/// included, without touching their leaves. Returns how many leaves were
/// still present (each a buffer mapping that should have been undone).
unsafe fn free_window(pdpt: PhysAddr) -> usize {
    let mut stale = 0;
    for slot in 0..ENTRIES {
        let e3 = read(pdpt, slot);
        if e3 & PRESENT == 0 || e3 & HUGE != 0 {
            continue;
        }
        let pd = next(e3);
        for dir in 0..ENTRIES {
            let e2 = read(pd, dir);
            if e2 & PRESENT == 0 || e2 & HUGE != 0 {
                continue;
            }
            let pt = next(e2);
            stale += (0..ENTRIES).filter(|&i| read(pt, i) & PRESENT != 0).count();
            crate::mem::free_frame(pt);
        }
        crate::mem::free_frame(pd);
    }
    crate::mem::free_frame(pdpt);
    stale
}

/// Copy `parent`'s private window into the empty `child`: `inherit` sees
/// each present leaf and returns what the child maps (`None`: nothing) and
/// what the parent's leaf becomes, or `Err` to stop (it took no reference
/// for that leaf). On `Err`, or when a table cannot be allocated, the copy
/// stops with what it built linked into `child`, whose teardown then gives
/// back every reference taken.
///
/// # Safety
/// Both spaces are live; `child` is fresh and private to the caller.
#[allow(clippy::type_complexity)]
pub unsafe fn clone_private(
    parent: AddressSpace,
    child: AddressSpace,
    mut inherit: impl FnMut(Leaf) -> Result<Option<(Leaf, Leaf)>, ()>,
) -> Result<(), ()> {
    let (parent, child) = (parent.root(), child.root());
    for slot in 0..USER_PML4_ENTRIES {
        let value = read(parent, slot);
        if value & PRESENT == 0 {
            continue;
        }
        let (copy, done) = clone_level(next(value), 3, &mut inherit);
        if let Some(copy) = copy {
            table(child)
                .add(slot)
                .write_volatile(copy.as_u64() | (value & !entry::ADDR));
        }
        done?;
    }
    Ok(())
}

/// Copy the table `src` of `level` into a fresh one. Returns the copy (if a
/// frame was there for it) and whether the whole subtree was copied.
#[allow(clippy::type_complexity)]
unsafe fn clone_level(
    src: PhysAddr,
    level: u8,
    inherit: &mut impl FnMut(Leaf) -> Result<Option<(Leaf, Leaf)>, ()>,
) -> (Option<PhysAddr>, Result<(), ()>) {
    crate::latency::window::poll_point();
    let Some(copy) = crate::mem::alloc_zeroed_frame() else {
        return (None, Err(()));
    };
    let (from, to) = (table(src), table(copy));
    for slot in 0..ENTRIES {
        let value = from.add(slot).read_volatile();
        if value & PRESENT == 0 {
            continue;
        }
        if level == 1 {
            match inherit(entry::decode(value)) {
                Ok(None) => {}
                Ok(Some((child, parent))) => {
                    to.add(slot)
                        .write_volatile(entry::encode_over(value, &child));
                    from.add(slot)
                        .write_volatile(entry::encode_over(value, &parent));
                }
                Err(()) => return (Some(copy), Err(())),
            }
        } else {
            let (sub, done) = clone_level(next(value), level - 1, inherit);
            if let Some(sub) = sub {
                to.add(slot)
                    .write_volatile(sub.as_u64() | (value & !entry::ADDR));
            }
            if done.is_err() {
                return (Some(copy), done);
            }
        }
    }
    (Some(copy), Ok(()))
}

/// Count the present 4 KiB leaves of `root` in `[start, end)` that `wanted`
/// accepts, descending only into tables that overlap the range.
pub fn count_leaves(
    space: AddressSpace,
    start: u64,
    end: u64,
    wanted: impl Fn(&Leaf) -> bool,
) -> u64 {
    let root = space.root();
    if end <= start {
        return 0;
    }
    // SAFETY: `root` is live (the module contract).
    unsafe { count_below(root, 4, 0, start, end, &wanted) }
}

/// [`count_leaves`] below the table `phys` of `level` that maps from `base`.
unsafe fn count_below(
    phys: PhysAddr,
    level: u8,
    base: u64,
    start: u64,
    end: u64,
    wanted: &impl Fn(&Leaf) -> bool,
) -> u64 {
    crate::latency::window::poll_point();
    let shift = 12 + 9 * (u32::from(level) - 1);
    let first = if start > base {
        ((start - base) >> shift) as usize
    } else {
        0
    };
    let mut count = 0;
    for slot in first..ENTRIES {
        let low = base + ((slot as u64) << shift);
        if low >= end {
            break;
        }
        let value = read(phys, slot);
        if value & PRESENT == 0 {
            continue;
        }
        if level == 1 {
            count += u64::from(wanted(&entry::decode(value)));
        } else if value & HUGE == 0 {
            count += count_below(next(value), level - 1, low, start, end, wanted);
        }
    }
    count
}

/// Give back the page tables and page directories of `root` in
/// `[start, end)` that no longer map anything. `flush` is called with an
/// address under each table taken out, before its frame is freed, and must
/// drop every CPU's cached walk of it.
pub fn reclaim_empty(space: AddressSpace, start: u64, end: u64, mut flush: impl FnMut(u64)) {
    let root = space.root();
    const PD_SPAN: u64 = 1 << 30;
    let mut block = start & !(PD_SPAN - 1);
    while block < end {
        // SAFETY: `root` is live (the module contract).
        unsafe { reclaim_directory(root, block, start, end, &mut flush) };
        block += PD_SPAN;
    }
}

/// Whether every entry of the table at `phys` is zero.
unsafe fn is_empty(phys: PhysAddr) -> bool {
    (0..ENTRIES).all(|i| read(phys, i) == 0)
}

/// [`reclaim_empty`] for the gigabyte at `block`.
unsafe fn reclaim_directory(
    root: PhysAddr,
    block: u64,
    start: u64,
    end: u64,
    flush: &mut impl FnMut(u64),
) {
    const PT_SPAN: u64 = 1 << 21;
    const PD_SPAN: u64 = 1 << 30;
    let e4 = read(root, index(block, 39));
    if e4 & PRESENT == 0 {
        return;
    }
    let pdpt = next(e4);
    let e3 = read(pdpt, index(block, 30));
    if e3 & PRESENT == 0 || e3 & HUGE != 0 {
        return;
    }
    let pd = next(e3);
    let mut span = block.max(start & !(PT_SPAN - 1));
    while span < end.min(block + PD_SPAN) {
        let slot = index(span, 21);
        let e2 = read(pd, slot);
        if e2 & PRESENT != 0 && e2 & HUGE == 0 && is_empty(next(e2)) {
            table(pd).add(slot).write_volatile(0);
            flush(span);
            crate::mem::free_frame(next(e2));
        }
        span += PT_SPAN;
    }
    if is_empty(pd) {
        table(pdpt).add(index(block, 30)).write_volatile(0);
        flush(block);
        crate::mem::free_frame(pd);
    }
}

/// Walk `root`'s tables below `end` (whole PML4 entries, from address 0):
/// `table` is told of each table under the root, `leaf` of each present 4 KiB
/// leaf with its address, in address order. Huge entries are skipped.
pub fn walk_all(
    space: AddressSpace,
    end: u64,
    mut table: impl FnMut(),
    mut leaf: impl FnMut(u64, Leaf),
) {
    let root = space.root();
    let slots = end.div_ceil(1 << 39).min(ENTRIES as u64) as usize;
    for slot in 0..slots {
        // SAFETY: `root` is live (the module contract).
        let value = unsafe { read(root, slot) };
        if value & PRESENT != 0 {
            let base = (slot as u64) << 39;
            // SAFETY: a present PML4 entry names a PDPT.
            unsafe { walk_below(next(value), 3, base, &mut table, &mut leaf) };
        }
    }
}

/// [`walk_all`] below the table `phys` of `level` that maps from `base`.
unsafe fn walk_below(
    phys: PhysAddr,
    level: u8,
    base: u64,
    table: &mut impl FnMut(),
    leaf: &mut impl FnMut(u64, Leaf),
) {
    crate::latency::window::poll_point();
    table();
    let shift = 12 + 9 * (u32::from(level) - 1);
    for slot in 0..ENTRIES {
        let value = read(phys, slot);
        if value & PRESENT == 0 {
            continue;
        }
        let va = base + ((slot as u64) << shift);
        if level == 1 {
            leaf(va, entry::decode(value));
        } else if value & HUGE == 0 {
            walk_below(next(value), level - 1, va, table, leaf);
        }
    }
}
