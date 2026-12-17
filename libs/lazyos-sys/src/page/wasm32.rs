//! WebAssembly pages: 4 KiB, the unit the kernel keeps a program's memory
//! in (`kernel/src/arch/wasm/layout.rs`), not the 64 KiB page
//! `memory.grow` counts.

/// `log2` of the page size.
pub const PAGE_SHIFT: u32 = 12;
