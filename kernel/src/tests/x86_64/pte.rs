//! The x86-64 page-table entry layout and raw walks behind the suite's
//! address-space checks: the bits a leaf carries, the four levels a walk
//! takes. `tests/mod.rs` re-exports them to the suites; a neutral check of
//! a mapping goes through `arch::aspace::leaf`/`query` instead.

use crate::mem::{self, PhysAddr};
use crate::tests::*;

/// Raw page-table entry bits (the public CPU-visible layout; COW uses bit 9).
pub(in crate::tests) const PTE_PRESENT: u64 = 1 << 0;
pub(in crate::tests) const PTE_WRITABLE: u64 = 1 << 1;
pub(in crate::tests) const PTE_USER: u64 = 1 << 2;
pub(in crate::tests) const PTE_ADDR: u64 = 0x000F_FFFF_FFFF_F000;
pub(in crate::tests) const COW_BIT: u64 = 1 << 9;

/// Whether the x86-64 walk the spurious-fault check uses lets ring 3 make
/// the access at `va` (`arch::pagewalk`), so a case can hold it to the PTE.
pub(in crate::tests) fn walk_allows(va: u64, write: bool, exec: bool) -> bool {
    crate::arch::pagewalk::user_access_allowed(va, write, exec)
}

/// Store `value` at `va`; whether the store faulted (`arch::probe`).
pub(in crate::tests) fn store_faults(va: u64, value: u64) -> bool {
    crate::arch::probe::write_faults(va, value)
}

/// Walk `table` to the 4 KiB PTE for `va`, if mapped. Scratch mappings are 4 KiB;
/// huge-page entries are not expected.
pub(in crate::tests) fn raw_entry(table: crate::mem::AddressSpace, va: u64) -> Option<u64> {
    let mut phys = crate::arch::aspace::root_for_test(table).as_u64();
    let mut entry = 0u64;
    for shift in [39u64, 30, 21, 12] {
        let ptr = mem::phys_view(PhysAddr::new(phys), crate::mem::PAGE_SIZE as usize).cast::<u64>();
        // Safety: `phys` is a live page table reachable through the physical map.
        entry = unsafe { ptr.add(((va >> shift) & 0x1ff) as usize).read_volatile() };
        if entry & PTE_PRESENT == 0 {
            return None;
        }
        phys = entry & PTE_ADDR;
    }
    Some(entry)
}

/// Every table entry above the leaf of `va` in `table` (PML4, PDPT and PD) is present, writable and
/// user-accessible. A CPU takes the *lowest* R/W bit of the walk, so a writable leaf under a read-only
/// parent is a write fault no handler can resolve: the leaf is not COW, the VMA allows the store (issue #853).
pub(in crate::tests) fn parents_writable(
    table: crate::mem::AddressSpace,
    va: u64,
) -> Result<(), String> {
    let chain = mem::pte_chain(table, va);
    for (level, name) in ["pml4", "pdpt", "pd"].into_iter().enumerate() {
        let entry = chain[level];
        check!(
            entry & PTE_PRESENT != 0,
            "the {name} entry above {va:#x} is not present"
        );
        check!(
            entry & PTE_WRITABLE != 0 && entry & PTE_USER != 0,
            "the {name} entry {entry:#x} above {va:#x} is not writable and user-accessible"
        );
    }
    Ok(())
}

/// Clears the R/W bit of the `level` entry (0 PML4, 1 PDPT, 2 PD) on `table`'s walk for `va`: a table
/// as an older kernel built it, for the paths that must repair one.
pub(in crate::tests) fn make_parent_read_only(
    table: crate::mem::AddressSpace,
    va: u64,
    level: usize,
) -> Result<(), String> {
    let mut phys = crate::arch::aspace::root_for_test(table).as_u64();
    for (depth, shift) in [39u64, 30, 21].into_iter().enumerate() {
        let ptr = mem::phys_view(PhysAddr::new(phys), crate::mem::PAGE_SIZE as usize).cast::<u64>();
        // Safety: `phys` is a live page table reachable through the physical map.
        let slot = unsafe { ptr.add(((va >> shift) & 0x1ff) as usize) };
        let entry = unsafe { slot.read_volatile() };
        check!(
            entry & PTE_PRESENT != 0,
            "no table at level {depth} for {va:#x}"
        );
        if depth == level {
            // Safety: as above; nothing else uses this scratch table.
            unsafe { slot.write_volatile(entry & !PTE_WRITABLE) };
            return Ok(());
        }
        phys = entry & PTE_ADDR;
    }
    Err(format!("no level {level}"))
}

/// Physical frame backing `va` in `table`.
pub(in crate::tests) fn frame_of(table: crate::mem::AddressSpace, va: u64) -> Result<u64, String> {
    let entry = raw_entry(table, va).ok_or_else(|| format!("no mapping for {va:#x}"))?;
    Ok(entry & PTE_ADDR)
}
