//! Counting the pages resident in a range of an address space.
//!
//! A reservation ([`vma::Vma::reserve`]) is charged to the user-memory quota
//! by its resident pages, so when one is unmapped the kernel needs to know how
//! many it had. The walk skips every absent page-table entry, so an 8 GiB
//! reservation with a few pages touched costs a few table visits, not two
//! million lookups.

use super::aspace::Leaf;
use super::*;

/// The present user 4 KiB leaves of `table` in `[start, end)`: the pages
/// [`unmap_range`] would clear there (shared copy-on-write pages count once
/// per address space, like [`user_table_frame_count`]).
pub fn resident_pages(space: AddressSpace, start: u64, end: u64) -> u64 {
    let start = start & !(PAGE_SIZE - 1);
    let end = end.min(USER_TOP);
    backend::count_leaves(space.root(), start, end, Leaf::is_user_ram)
}

/// How many page-table frames mapping a page at `va` in `table` would have
/// to allocate (0 to 3: the PDPT, PD and PT levels that are not there yet).
///
/// A reservation is charged by its pages, so a fault that creates tables is
/// charged for them too: touching one page in each 2 MiB of a huge reservation
/// would otherwise pin a table frame per page for free. The tables stay until
/// the address space dies, and so does their charge.
pub fn missing_tables(space: AddressSpace, va: u64) -> u64 {
    backend::missing_tables(space.root(), va)
}
