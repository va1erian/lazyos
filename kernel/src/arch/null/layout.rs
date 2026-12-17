//! S5: the virtual address-space layout, with placeholder values: a 4 KiB
//! page, a 47-bit user half with a shared-buffer window at its top and the
//! kernel in the upper half. A real backend draws its own map.

use core::ops::Range;

/// The size of a page and of a physical frame.
pub const PAGE_SIZE: u64 = 1 << PAGE_SHIFT;
/// `log2(PAGE_SIZE)`.
pub const PAGE_SHIFT: u32 = 12;

/// Top-level table entries that are each address space's own.
pub const USER_PML4_ENTRIES: usize = 255;
/// One past the highest private user address.
pub const USER_TOP: u64 = (USER_PML4_ENTRIES as u64) << 39;
/// One past the highest address a program can reach.
pub const USER_END: u64 = 1 << 47;
/// The shared-buffer window, above the private window.
pub const SHARED_WINDOW: Range<u64> = USER_TOP..USER_END;
/// The shared-buffer window's top-level entry.
pub const SHARED_WINDOW_INDEX: usize = USER_PML4_ENTRIES;
/// The lowest kernel address.
pub const KERNEL_BASE: u64 = 0xffff_8000_0000_0000;
/// The kernel address of `ptr`, a pointer to kernel memory.
#[cfg(lazyos_tests)]
pub fn kernel_address(ptr: *const u8) -> u64 {
    ptr as usize as u64
}

/// The kernel heap's base and span.
pub const HEAP_START: u64 = 0xffff_c000_0000_0000;
pub const HEAP_SPAN: u64 = 1 << 39;

/// Stop the boot if the kernel's own table maps anything an address space
/// would not inherit.
pub fn check_kernel_table(_kernel: super::aspace::AddressSpace) {
    unimplemented!()
}
