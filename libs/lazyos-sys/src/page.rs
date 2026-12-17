//! The CPU's page: the unit the kernel maps memory in and hands out DMA
//! memory in, so the size a program rounds a mapping or a DMA claim up to.
//!
//! One value per CPU, chosen like the gate (`raw.rs`): `page/x86_64.rs` and
//! `page/wasm32.rs`, a `page/<cpu>.rs` beside them for another CPU, and
//! `page/none.rs` for a CPU without a backend. The kernel asserts its own page size
//! (`arch::layout::PAGE_SIZE`) equals this one, so a library that reads it
//! (the memory bookkeeping, the NIC and Wi-Fi rings, the drivers' DMA
//! regions) agrees with the kernel on every CPU.

#[cfg(not(any(target_arch = "x86_64", target_arch = "wasm32")))]
#[path = "page/none.rs"]
mod cpu;
#[cfg(target_arch = "wasm32")]
#[path = "page/wasm32.rs"]
mod cpu;
#[cfg(target_arch = "x86_64")]
#[path = "page/x86_64.rs"]
mod cpu;

pub use cpu::PAGE_SHIFT;

/// Bytes in one page.
pub const PAGE_SIZE: usize = 1 << PAGE_SHIFT;
