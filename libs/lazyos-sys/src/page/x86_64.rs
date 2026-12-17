//! x86-64 pages: 4 KiB, the smallest leaf of the four-level tables.

/// `log2` of the page size.
pub const PAGE_SHIFT: u32 = 12;
