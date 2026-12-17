//! What the paging structures say about one address in the loaded address
//! space, read through the backend's own walk (`aspace::chain`): it reports
//! exactly the entries, independent of the mapper and the VMA layer, which
//! is what a fault diagnosis has to compare the CPU (or a hypervisor's
//! emulator) against.

use super::aspace;
use super::aspace::entry::{HUGE, NX, PRESENT, USER, WRITABLE};

/// Paging levels from PML4 down, with the linear-address shift of each index.
pub const LEVELS: [(&str, u64); 4] = [("pml4", 39), ("pdpt", 30), ("pd", 21), ("pt", 12)];

/// The entries mapping `addr` in the loaded address space, PML4 first, up to
/// and including the first not-present or leaf (4 KiB or huge) entry. Returns
/// the entries and how many of them are valid.
pub fn walk(addr: u64) -> ([u64; 4], usize) {
    // The tables in `CR3`, not the published space: a diagnosis compares
    // against what the CPU walked.
    let entries = aspace::chain(aspace::loaded(), addr);
    let count = entries
        .iter()
        .enumerate()
        .position(|(depth, &entry)| entry & PRESENT == 0 || is_leaf(depth, entry))
        .map_or(LEVELS.len(), |depth| depth + 1);
    (entries, count)
}

/// Whether `entry` at `depth` (0 for the PML4) maps a page rather than naming
/// the next table: a PT entry always, a PDPT/PD entry with PS set (1 GiB /
/// 2 MiB page). PS is reserved in a PML4 entry, so it never ends a walk there.
fn is_leaf(depth: usize, entry: u64) -> bool {
    depth == LEVELS.len() - 1 || (depth > 0 && entry & HUGE != 0)
}

/// Whether the walk of `addr` ends in a leaf and every entry on it has all
/// of `bits`, and none of `clear`.
fn every_entry(addr: u64, bits: u64, clear: u64) -> bool {
    let (entries, count) = walk(addr);
    is_leaf(count - 1, entries[count - 1])
        && entries[..count]
            .iter()
            .all(|entry| entry & bits == bits && entry & clear == 0)
}

/// Whether `addr` is mapped present and writable at every level, through a
/// leaf entry. Supervisor writes honour the R/W bits because the kernel sets
/// `CR0.WP`.
pub fn writable(addr: u64) -> bool {
    every_entry(addr, PRESENT | WRITABLE, 0)
}

/// Whether the loaded address space lets ring 3 perform the access at `addr`:
/// present and user-accessible at every level through a leaf, writable for a
/// write, executable (NX clear) for an instruction fetch. A genuine `#PF` for
/// such an access cannot exist, so a fault reported for one is spurious.
pub fn user_access_allowed(addr: u64, write: bool, exec: bool) -> bool {
    let bits = PRESENT | USER | if write { WRITABLE } else { 0 };
    every_entry(addr, bits, if exec { NX } else { 0 })
}
