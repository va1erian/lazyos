//! The page attribute table: how the kernel gets write-combining pages for
//! the framebuffer (H1 of `docs/real-pc-boot-plan.md`; the policy of when
//! is `mem::wc`).
//!
//! PAT entry 7 (PTE bits PAT|PCD|PWT) is unused by the kernel: user MMIO is
//! entry 3 (PCD|PWT), everything else entry 0, and bit 7 of a 4 KiB leaf is
//! never set elsewhere. [`write_combine`] reprograms that entry to WC and
//! points the framebuffer's leaves at it. Per the Intel SDM, PAT WC wins
//! over an MTRR UC range, so this works whatever the firmware set. The
//! physical-memory map's alias of the same range stays as it was; nothing
//! ever touches the framebuffer through it.

use crate::mem::{phys_view, PhysAddr, PAGE_SIZE};
use x86_64::registers::control::Cr3;

use super::entry::{PAT_4K, PCD, PWT};

/// `IA32_PAT`.
const IA32_PAT: u32 = 0x277;
/// The PAT memory-type encoding of write-combining.
const PAT_WC: u64 = 0x01;
/// PAT entry the framebuffer uses.
const WC_ENTRY: u32 = 7;
const PTE_PRESENT: u64 = 1;
const PTE_HUGE: u64 = 1 << 7;
const PTE_ADDR: u64 = 0x000F_FFFF_FFFF_F000;
/// Most framebuffer pages remapped (a 8K mode at 4 bytes per pixel is 32k).
const MAX_PAGES: u64 = 64 * 1024;

/// Whether the CPU has a PAT (CPUID.1:EDX bit 16).
fn has_pat() -> bool {
    core::arch::x86_64::__cpuid(1).edx & (1 << 16) != 0
}

/// The 4 KiB leaf entry mapping `va` in the active table, or why not.
pub fn leaf_4k(va: u64) -> Result<*mut u64, &'static str> {
    let mut table = Cr3::read().0.start_address().as_u64();
    for shift in [39u64, 30, 21] {
        let entries = phys_view(PhysAddr::new(table), PAGE_SIZE as usize).cast::<u64>();
        // SAFETY: `table` is a present page-table frame (the root, or named
        // by a present non-huge entry above), reachable through the
        // physical-memory map; the index is below 512.
        let entry = unsafe {
            entries
                .add(((va >> shift) & 0x1FF) as usize)
                .read_volatile()
        };
        if entry & PTE_PRESENT == 0 {
            return Err("not mapped");
        }
        if entry & PTE_HUGE != 0 {
            return Err("mapped with a large page");
        }
        table = entry & PTE_ADDR;
    }
    let entries = phys_view(PhysAddr::new(table), PAGE_SIZE as usize).cast::<u64>();
    // SAFETY: as above, for the last level.
    let entry = unsafe { entries.add(((va >> 12) & 0x1FF) as usize) };
    // SAFETY: `entry` points into a live page-table frame.
    if unsafe { entry.read_volatile() } & PTE_PRESENT == 0 {
        return Err("not mapped");
    }
    Ok(entry)
}

/// Point the present 4 KiB kernel leaf at `va` at `leaf` in place (the
/// framebuffer window's remap), or say why there is no such leaf; the
/// caller flushes it.
#[inline]
pub fn set_kernel_leaf(va: u64, leaf: &crate::mem::aspace::Leaf) -> Result<(), &'static str> {
    let entry = leaf_4k(va)?;
    // SAFETY: a present 4 KiB leaf of the active table, just walked; the
    // caller owns what maps there.
    unsafe { entry.write_volatile(super::entry::encode(leaf)) };
    Ok(())
}

/// Make `[va, va + len)` (the framebuffer) write-combining. Returns the pages
/// remapped, or why nothing was changed: every leaf is checked before any is
/// written, so a refusal leaves the mapping exactly as the bootloader made it.
pub fn write_combine(va: u64, len: u64) -> Result<u64, &'static str> {
    if !has_pat() {
        return Err("no PAT");
    }
    if !va.is_multiple_of(PAGE_SIZE) || len == 0 {
        return Err("unaligned framebuffer");
    }
    let pages = len.div_ceil(PAGE_SIZE);
    if pages > MAX_PAGES {
        return Err("framebuffer too large");
    }
    for page in 0..pages {
        leaf_4k(va + page * PAGE_SIZE)?;
    }
    crate::arch::irq::without(|| {
        let pat = crate::arch::msr::read(IA32_PAT);
        let shift = WC_ENTRY * 8;
        let wanted = (pat & !(0xFF << shift)) | (PAT_WC << shift);
        // SAFETY: the SDM's sequence for a PAT change on one CPU: flush the
        // caches, write the MSR, flush again; no mapping used entry 7 before.
        unsafe { core::arch::asm!("wbinvd", options(nostack, preserves_flags)) };
        crate::arch::msr::write(IA32_PAT, wanted);
        for page in 0..pages {
            if let Ok(entry) = leaf_4k(va + page * PAGE_SIZE) {
                // SAFETY: a present 4 KiB leaf of the active table (checked
                // above); only its memory-type bits change.
                unsafe { entry.write_volatile(entry.read_volatile() | PAT_4K | PCD | PWT) };
            }
        }
        crate::mem::tlb::shootdown_all(crate::mem::boot_space());
        // SAFETY: as above; drops any line cached under the old type.
        unsafe { core::arch::asm!("wbinvd", options(nostack, preserves_flags)) };
    });
    Ok(pages)
}

/// The AP's own `IA32_PAT`: the same write-combining entry the BSP
/// installed ([`write_combine`]). The PAT is a per-CPU MSR and the
/// framebuffer's mapping is machine-wide, so every CPU that can touch the
/// framebuffer needs the entry before interrupts/user code — at AP init.
pub fn this_cpu() {
    if !has_pat() {
        return;
    }
    let pat = crate::arch::msr::read(IA32_PAT);
    let shift = WC_ENTRY * 8;
    let wanted = (pat & !(0xFF << shift)) | (PAT_WC << shift);
    if wanted != pat {
        crate::arch::msr::write(IA32_PAT, wanted);
    }
}

/// Whether `va`'s leaf selects the write-combining entry and that entry is
/// programmed WC (the kernel suite checks the framebuffer with it).
#[cfg_attr(not(lazyos_tests), allow(dead_code))] // Read by the kernel suite.
pub fn is_write_combining(va: u64) -> bool {
    let want = PAT_4K | PCD | PWT;
    let leaf_wc = leaf_4k(va).is_ok_and(|entry| {
        // SAFETY: `leaf_4k` returned a present leaf of the active table.
        let bits = unsafe { entry.read_volatile() };
        bits & want == want
    });
    let pat = crate::arch::msr::read(IA32_PAT);
    leaf_wc && (pat >> (WC_ENTRY * 8)) & 0xFF == PAT_WC
}

/// After a page's memory type changed (and its translation was shot down):
/// write back and drop every line cached under the old type, so none is
/// later written back over device registers.
pub fn drop_stale_lines() {
    // SAFETY: `wbinvd` writes back and invalidates the caches; ring 0 only.
    unsafe { core::arch::asm!("wbinvd", options(nostack, preserves_flags)) };
}
