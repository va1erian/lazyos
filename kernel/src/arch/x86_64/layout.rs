//! S5: the x86-64 virtual address-space layout every address space shares.
//! The neutral kernel reads it through `mem::layout`.
//!
//! ```text
//! 0x0000_0000_0000_0000 ┐
//!                       │ private user window: PML4 entries 0..=254 (~127.5 TiB),
//!                       │ owned by each address space (fork copies it, teardown
//!                       │ frees it); the per-ABI layout inside it is in
//!                       │ `process::linux::layout` and `process` (native)
//! 0x0000_7f80_0000_0000 ┤ USER_TOP: shared-buffer window, PML4 entry 255
//!                       │ (512 GiB), each table's own, built on demand (`ipc::shared_va`)
//! 0x0000_8000_0000_0000 ┘ USER_END: end of the canonical lower half
//! 0xffff_8000_0000_0000 ┐ KERNEL_BASE: bootloader mappings: kernel image, boot
//!                       │ stack, boot info, framebuffer, physical-memory map
//!                       │ (entries 256..=383)
//! 0xffff_c000_0000_0000 ┤ kernel heap (entry 384, `mem::heap`), grown on demand
//! 0xffff_c080_0000_0000 ┘ unused kernel half
//! ```
//!
//! The two lower windows differ between address spaces. `new_user_table`
//! copies the kernel half (entries above [`SHARED_WINDOW_INDEX`]) from the boot
//! table, so the kernel half must have its top-level entries before the first
//! address space is created, and the kernel must keep nothing it needs below
//! it: [`check_kernel_table`] verifies that at boot.

use core::ops::Range;

use crate::error::{kstop, KError};

/// The size of a page and of a physical frame.
pub const PAGE_SIZE: u64 = 4096;
/// `log2(PAGE_SIZE)`: an address shifted right by it is a page number.
pub const PAGE_SHIFT: u32 = 12;

/// PML4 entries `0..USER_PML4_ENTRIES` are each address space's own.
pub const USER_PML4_ENTRIES: usize = 255;
/// One past the highest private user address.
pub const USER_TOP: u64 = (USER_PML4_ENTRIES as u64) << 39;
/// One past the highest address a program can reach: the end of the
/// canonical lower half, shared-buffer window included.
pub const USER_END: u64 = 1 << 47;
/// The shared-buffer window (PML4 entry 255), above the private window.
/// Every address space builds its own subtree there on demand: a buffer is
/// visible only where it was mapped.
pub const SHARED_WINDOW: Range<u64> = USER_TOP..USER_END;
/// The shared-buffer window's PML4 entry.
pub const SHARED_WINDOW_INDEX: usize = USER_PML4_ENTRIES;
/// The lowest kernel address: the start of the canonical upper half.
pub const KERNEL_BASE: u64 = 0xffff_8000_0000_0000;
/// The kernel address of `ptr`, a pointer to kernel memory: the pointer
/// itself here (the suite's check that a kernel address is never a user one).
#[cfg(lazyos_tests)]
pub fn kernel_address(ptr: *const u8) -> u64 {
    ptr as u64
}

/// Virtual base of the kernel heap (`mem::heap`): PML4 entry 384, in the
/// kernel half and outside the range the bootloader places its own mappings
/// in (`kernel_main`'s `BootloaderConfig`).
pub const HEAP_START: u64 = 0xffff_c000_0000_0000;
/// Virtual span reserved for the heap: one PML4 entry (512 GiB).
pub const HEAP_SPAN: u64 = 1 << 39;

/// Stop the boot if the kernel's own table maps anything in PML4 entries
/// `1..=255`: an address space would not inherit it (entry 0 holds the
/// bootloader's identity-mapped hand-off code, which the kernel never uses
/// again). A mapping there means the bootloader ignored the dynamic range.
pub fn check_kernel_table(kernel: super::aspace::AddressSpace) {
    let kernel = kernel.root();
    for index in 1..=USER_PML4_ENTRIES {
        // SAFETY: `kernel` is the live boot PML4, reachable through the
        // physical-memory map, and `index` is below 512.
        let entry = unsafe { super::aspace::read(kernel, index) };
        if entry & super::aspace::entry::PRESENT != 0 {
            crate::serial_println!("mem: kernel PML4 entry {index} is in use: {entry:#x}");
            kstop(KError::Io, "kernel mapping inside the user half");
        }
    }
}
