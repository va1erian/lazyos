//! Single-address walks: finding a leaf's entry, replacing it in place,
//! stepping over absent ranges, and the diagnostic and kernel-half lookups.

use super::entry::{self, ADDR, HUGE, PCD, PRESENT, PWT, USER, WRITABLE};
use super::{index, next, read, table, AddressSpace, SHIFTS};
use crate::mem::aspace::Leaf;
use crate::mem::PhysAddr;

/// The entry of the present 4 KiB leaf for `va` in `root`. `None` when the
/// path is absent or a huge page covers `va`. Never allocates.
///
/// # Safety
/// `root` must be a live table whose lower levels are stable while the
/// returned pointer is used.
pub(super) unsafe fn slot(root: PhysAddr, va: u64) -> Option<*mut u64> {
    let mut phys = root;
    for shift in [39, 30, 21] {
        let value = read(phys, index(va, shift));
        if value & PRESENT == 0 || (shift != 39 && value & HUGE != 0) {
            return None;
        }
        phys = next(value);
    }
    let slot = table(phys).add(index(va, 12));
    (slot.read_volatile() & PRESENT != 0).then_some(slot)
}

/// Write `leaf` over the present leaf `slot` of `va`, returning the old one.
/// A writable user leaf gets a writable walk: a CPU takes the lowest R/W bit
/// of the whole walk, so a read-only parent under a writable leaf is a store
/// that faults again with nothing left to resolve (issue #853). [`super::map`]
/// builds every parent writable already; this keeps the in-place paths from
/// depending on it.
///
/// # Safety
/// `slot` is the present leaf entry of `va` in the live table `root`.
pub(super) unsafe fn replace(root: PhysAddr, va: u64, slot: *mut u64, leaf: &Leaf) -> Leaf {
    let old = slot.read_volatile();
    slot.write_volatile(entry::encode_over(old, leaf));
    if leaf.prot.write && leaf.prot.user {
        make_walk_writable(root, va);
    }
    entry::decode(old)
}

/// Make the entries above `va`'s leaf writable where they are not. Only
/// entries of a user walk are touched (user-accessible, not huge). Flushes
/// `va` on this CPU when it changed anything: parents only loosen, so other
/// CPUs take the fault and find the walk already fixed (`mem::tlb`).
///
/// # Safety
/// `root` must be a live table whose lower levels are stable for the call.
unsafe fn make_walk_writable(root: PhysAddr, va: u64) {
    let mut phys = root;
    let mut changed = false;
    for shift in [39, 30, 21] {
        let slot = table(phys).add(index(va, shift));
        let value = slot.read_volatile();
        if value & PRESENT == 0 || value & USER == 0 || (shift != 39 && value & HUGE != 0) {
            break;
        }
        if value & WRITABLE == 0 {
            slot.write_volatile(value | WRITABLE);
            changed = true;
        }
        phys = next(value);
    }
    if changed {
        super::invalidate(va);
    }
}

/// The first address after `va`'s page that a walk of `root` cannot rule
/// out as empty: `va` itself when its page table is present, otherwise the
/// start of the next region whose absent (or huge, which the 4 KiB walkers
/// never touch) PML4, PDPT or PD entry hides it.
///
/// # Safety
/// `root` must be live and `va < layout::USER_END`.
pub(super) unsafe fn skip_absent(root: PhysAddr, va: u64) -> u64 {
    let mut phys = root;
    for shift in [39u64, 30, 21] {
        let value = read(phys, index(va, shift));
        if value & PRESENT == 0 || (shift < 39 && value & HUGE != 0) {
            let span = 1u64 << shift;
            return (va & !(span - 1)) + span;
        }
        phys = next(value);
    }
    va
}

/// The first address at or after `va` whose page table is present: `va`
/// itself when it is, else the start of the next region the absent upper
/// levels do not hide. `va` at or above the end of the lower half comes
/// back unchanged. A range walker over mostly holes steps with it.
pub fn next_populated(space: AddressSpace, va: u64) -> u64 {
    let root = space.root();
    if va >= super::super::layout::USER_END {
        return va;
    }
    // SAFETY: `root` is live (the module contract) and `va < USER_END`.
    unsafe { skip_absent(root, va) }
}

/// The raw entries on `root`'s walk for `va`, PML4 first; the walk stops
/// (leaving zeros) at the first absent or huge entry. A diagnostic view for
/// fault reports and tests: it never allocates or changes anything.
pub fn chain(space: AddressSpace, va: u64) -> [u64; 4] {
    let root = space.root();
    let mut chain = [0u64; 4];
    let mut phys = root;
    for (level, shift) in SHIFTS.into_iter().enumerate() {
        // SAFETY: `phys` is `root` or a table a present, non-huge entry of
        // the previous level named.
        let value = unsafe { read(phys, index(va, shift)) };
        chain[level] = value;
        if value & PRESENT == 0 || (level > 0 && value & HUGE != 0) {
            break;
        }
        phys = next(value);
    }
    chain
}

/// How many tables a 4 KiB mapping at `va` would have to build: the levels
/// below the first absent entry (0 when the walk reaches a page table or a
/// huge page).
pub fn missing_tables(space: AddressSpace, va: u64) -> u64 {
    let root = space.root();
    let mut phys = root;
    for (level, shift) in [(4u64, 39u64), (3, 30), (2, 21)] {
        // SAFETY: as in [`chain`].
        let value = unsafe { read(phys, index(va, shift)) };
        if value & PRESENT == 0 {
            return level - 1;
        }
        if value & HUGE != 0 {
            return 0;
        }
        phys = next(value);
    }
    0
}

/// The leaf entry mapping the kernel address `va` in the active table, and
/// the size of the page it maps.
fn kernel_leaf(va: u64) -> Option<(*mut u64, u64)> {
    let mut phys = super::active_root();
    for (level, shift) in SHIFTS.into_iter().enumerate() {
        // SAFETY: `phys` is the active PML4 or the table a present, non-leaf
        // entry of the previous level named, and the index is below 512.
        let slot = unsafe { table(phys).add(index(va, shift)) };
        // SAFETY: as above; one volatile read.
        let value = unsafe { slot.read_volatile() };
        if value & PRESENT == 0 {
            return None;
        }
        if shift == 12 || (level > 0 && value & HUGE != 0) {
            return Some((slot, 1 << shift));
        }
        phys = PhysAddr::new(value & ADDR);
    }
    None
}

/// The size of the page that maps the kernel address `va`, if one does.
pub fn kernel_span(va: u64) -> Option<u64> {
    kernel_leaf(va).map(|(_, size)| size)
}

/// Make the kernel page mapping `va` uncached, returning its size; the
/// caller flushes it. Changes only the memory type, never the address or
/// the permissions.
pub fn uncache_kernel(va: u64) -> Option<u64> {
    let (slot, size) = kernel_leaf(va)?;
    // SAFETY: `slot` is a present leaf of the active table, just walked.
    unsafe { slot.write_volatile(slot.read_volatile() | PCD | PWT) };
    Some(size)
}

/// The physical address behind the kernel virtual address `va` in the
/// active table (a DMA buffer's, for a device), or `None` where nothing maps
/// it. The bootloader maps the kernel and the physical-memory window at
/// unrelated dynamic offsets, so subtracting one from the other is not
/// enough. `va` must be canonical (the walk asserts it, as it always has).
pub fn kernel_phys(va: u64) -> Option<PhysAddr> {
    const PRESENT: u64 = 1 << 0;
    const HUGE: u64 = 1 << 7;
    const ADDR: u64 = 0x000F_FFFF_FFFF_F000;

    let virt = x86_64::VirtAddr::new(va);
    let mut table = super::active_root().as_u64();
    for shift in [39u64, 30, 21, 12] {
        let pointer = crate::mem::phys_view(PhysAddr::new(table), crate::mem::PAGE_SIZE as usize)
            .cast::<u64>();
        // SAFETY: `table` is a live page-table frame reachable through the
        // physical-memory mapping.
        let entry = unsafe {
            pointer
                .add(((virt.as_u64() >> shift) & 0x1FF) as usize)
                .read_volatile()
        };
        if entry & PRESENT == 0 {
            return None;
        }
        // A 1 GiB (PDPTE) or 2 MiB (PDE) huge mapping covers the range whole.
        if (shift == 30 || shift == 21) && entry & HUGE != 0 {
            let size = 1u64 << shift;
            return Some(PhysAddr::new((entry & ADDR) | (virt.as_u64() & (size - 1))));
        }
        table = entry & ADDR;
    }
    Some(PhysAddr::new(
        table | crate::mem::layout::page_offset(virt.as_u64()),
    ))
}
