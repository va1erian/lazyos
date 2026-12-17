//! Reclaiming page-table frames that an unmapped range left empty.
//!
//! [`super::unmap_range`] clears leaves but leaves the tables in place, which is
//! right for address-space teardown ([`super::free_user_table`] reaps them) but
//! leaks a page-table frame per range for a long-lived address space whose
//! mappings come and go (shared buffers, issue #237).

use super::backend;
use crate::mem::AddressSpace;

/// Free the (level-1) page table and (level-2) page directory frames under
/// `[start, end)` that no longer hold any entry, clearing the entries that
/// named them. The PDPT (and PML4 entry) stay for the address space's next
/// mapping; the space's teardown reaps the shared-buffer window's PDPT. Callers
/// must have unmapped every leaf in the range.
pub fn reclaim_empty_tables(space: AddressSpace, start: u64, end: u64) {
    // INVLPG also drops cached paging-structure entries for the address.
    backend::reclaim_empty(space, start, end, |va| super::tlb::shootdown(space, va, 1));
}
