//! S5 on WebAssembly: the kernel's one linear memory, and the user window.
//!
//! A WebAssembly kernel addresses one flat memory with 32-bit pointers and
//! no translation. The neutral kernel still speaks of a 64-bit layout with
//! the kernel above the user window (`mem::layout`), so this backend names
//! its memory there: kernel virtual address `KERNEL_BASE + n` is byte `n`
//! of the linear memory, and so is physical address `n` (the physical map
//! starts at `KERNEL_BASE`). `KERNEL_BASE`'s low 32 bits are zero, so the
//! pointer a 64-bit kernel address converts to (`as *mut u8`, which keeps
//! the low 32 bits on this target) is that byte. A pointer Rust made itself
//! (a stack or heap buffer) is the bare offset, below `USER_END`: the reason
//! the suite's trusted-pointer mode cannot work here
//! (docs/architecture/portability.md, "What WA1b changed").
//!
//! ```text
//! linear memory (bytes)
//! 0x0000_0000 ┐ the kernel image's data and its stack (`kernel/build.rs`)
//! 0x0c00_0000 ┤ FRAMEBUFFER: the console's pixels, 4 MiB
//! 0x1000_0000 ┤ HEAP_START: the kernel heap, HEAP_SPAN, never remapped
//! 0x2000_0000 ┤ RAM_START: the frames `mem::init` manages, RAM_BYTES
//! 0x4000_0000 ┘ the memory's end (`platform::handoff` grows it there)
//! ```
//!
//! The user window keeps the neutral 47-bit shape: user pages are frames
//! of this memory, kept by the backend's own table (`aspace`), and the
//! kernel reaches them only through the copy seams. A program's 32-bit
//! memory is its own, outside this one (WA2b: `aspace/program.rs`), its
//! addresses below 4 GiB, under the window.

use core::ops::Range;

/// The size of a page and of a physical frame (the kernel's unit, not the
/// 64 KiB WebAssembly page).
pub const PAGE_SIZE: u64 = 1 << PAGE_SHIFT;
/// `log2(PAGE_SIZE)`.
pub const PAGE_SHIFT: u32 = 12;

/// The user window's top-level slots, as the neutral walkers count them.
pub const USER_PML4_ENTRIES: usize = 255;
/// One past the highest private user address.
pub const USER_TOP: u64 = (USER_PML4_ENTRIES as u64) << 39;
/// One past the highest address a program can name.
pub const USER_END: u64 = 1 << 47;
/// The shared-buffer window, above the private window.
pub const SHARED_WINDOW: Range<u64> = USER_TOP..USER_END;
/// The shared-buffer window's top-level slot.
pub const SHARED_WINDOW_INDEX: usize = USER_PML4_ENTRIES;
/// The lowest kernel address: byte 0 of the linear memory.
pub const KERNEL_BASE: u64 = 0xffff_8000_0000_0000;

/// The kernel heap: a fixed range of the linear memory (`HEAP_SPAN`
/// bytes), backed from the start, which `mem::map_kernel_range` hands out
/// without mapping anything (`aspace::KERNEL_FIXED`).
pub const HEAP_START: u64 = KERNEL_BASE + HEAP_OFFSET;
/// Bytes the heap may grow to.
pub const HEAP_SPAN: u64 = 256 << 20;
/// The heap's first byte in the linear memory.
pub const HEAP_OFFSET: u64 = 0x1000_0000;

/// The console's framebuffer in the linear memory, and its size.
pub const FRAMEBUFFER: u64 = 0x0c00_0000;
pub const FRAMEBUFFER_BYTES: u64 = 4 << 20;

/// The frames the kernel allocates: physical `RAM_START..RAM_START +
/// RAM_BYTES`, the same bytes of the linear memory.
pub const RAM_START: u64 = HEAP_OFFSET + HEAP_SPAN;
pub const RAM_BYTES: u64 = 512 << 20;
/// The linear memory's size once the boot grew it.
pub const MEMORY_BYTES: u64 = RAM_START + RAM_BYTES;

// The memory must fit a 32-bit index, and the kernel half's base must leave
// a 64-bit kernel address's low 32 bits equal to the memory offset.
const _: () = assert!(MEMORY_BYTES <= 1 << 32);
const _: () = assert!(KERNEL_BASE & 0xffff_ffff == 0);
const _: () = assert!(FRAMEBUFFER + FRAMEBUFFER_BYTES <= HEAP_OFFSET);

/// The kernel address of `ptr`, a pointer to kernel memory: Rust's pointer
/// is the memory offset, and the kernel half starts at its byte 0.
#[cfg(lazyos_tests)]
pub fn kernel_address(ptr: *const u8) -> u64 {
    KERNEL_BASE + ptr as usize as u64
}

/// The byte of the linear memory a kernel address names, `None` outside it.
#[inline]
pub fn offset_of(va: u64) -> Option<usize> {
    let offset = va.checked_sub(KERNEL_BASE)?;
    (offset < MEMORY_BYTES).then_some(offset as usize)
}

/// Nothing to check: the kernel's own space maps nothing (`aspace`).
pub fn check_kernel_table(_kernel: super::aspace::AddressSpace) {}
