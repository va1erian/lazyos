//! No backend: a build for a CPU LazyOS does not run on yet (a type-check of
//! another target). 4 KiB, the granule the kernel's `null` backend assumes
//! (`kernel/src/arch/null/layout.rs`) and every CPU LazyOS may target
//! supports; a real backend states its own in `page/<cpu>.rs`.

/// `log2` of the page size.
pub const PAGE_SHIFT: u32 = 12;
