//! S5: the virtual address-space layout every address space shares, as the
//! neutral kernel sees it. The backend picks the values
//! (`arch/x86_64/layout.rs` draws the x86-64 map); every user-address limit
//! in the kernel is one of these, never a literal.
//!
//! - `0 .. USER_TOP`: the private user window, each address space's own.
//! - [`SHARED_WINDOW`] (`USER_TOP .. USER_END`): shared buffers, mapped per
//!   address space on demand (`ipc::shared_va`). A user pointer may point
//!   here, so pointer validation stops at [`USER_END`], not `USER_TOP`.
//! - `KERNEL_BASE ..`: the kernel.

pub use crate::arch::layout::{
    check_kernel_table, KERNEL_BASE, PAGE_SHIFT, PAGE_SIZE, SHARED_WINDOW, USER_END, USER_TOP,
};
// The page-table walkers (`cow`, `uspace`, `accounting`) still index the
// top-level table directly; the address-space seam (S6, stage A3) hides them.
pub use crate::arch::layout::{SHARED_WINDOW_INDEX, USER_PML4_ENTRIES};

/// Lowest address the bootloader may place its dynamic mappings at.
pub const BOOT_DYNAMIC_START: u64 = KERNEL_BASE;
/// Highest address the bootloader may place its dynamic mappings at (below
/// the heap's top-level entry).
pub const BOOT_DYNAMIC_END: u64 = super::HEAP_START - PAGE_SIZE;

/// Whether `addr` is one a program may name: below [`USER_END`], the
/// shared-buffer window included.
#[inline]
pub const fn is_user(addr: u64) -> bool {
    addr < USER_END
}

/// Whether `[addr, addr + len)` lies wholly in the user range, without
/// overflowing.
#[inline]
pub const fn is_user_range(addr: u64, len: u64) -> bool {
    match addr.checked_add(len) {
        Some(end) => end <= USER_END,
        None => false,
    }
}

/// `addr` rounded down to its page.
#[inline]
pub const fn page_down(addr: u64) -> u64 {
    addr & !(PAGE_SIZE - 1)
}

/// `addr`'s offset inside its page.
#[inline]
pub const fn page_offset(addr: u64) -> u64 {
    addr & (PAGE_SIZE - 1)
}

/// `addr` rounded up to a page boundary, or `None` past the top of the
/// address space.
#[inline]
pub const fn page_up(addr: u64) -> Option<u64> {
    match addr.checked_add(PAGE_SIZE - 1) {
        Some(end) => Some(page_down(end)),
        None => None,
    }
}

/// Whether `addr` is page aligned.
#[inline]
pub const fn is_page_aligned(addr: u64) -> bool {
    page_offset(addr) == 0
}

const _: () = assert!(PAGE_SIZE == 1 << PAGE_SHIFT);
const _: () = assert!(PAGE_SIZE == membook::frames::FRAME_SIZE);
const _: () = assert!(USER_TOP == SHARED_WINDOW.start && SHARED_WINDOW.end == USER_END);
const _: () = assert!(USER_END <= KERNEL_BASE);
