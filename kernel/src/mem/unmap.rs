//! Tearing a user mapping down: `unmap_range` (frames freed, the other CPUs
//! flushed before they are) and `remap_page` (`mremap`), split out of `uspace.rs`
//! to keep that file under its budget.

use super::*;

/// Drop `[start, end)` from `table`'s user mappings: clear each present leaf
/// and return its frame to the allocator (shared COW frames just lose one
/// reference). Page tables are left in place; [`free_user_table`] reaps them.
/// Returns the number of leaves cleared.
pub fn unmap_range(space: AddressSpace, start: u64, end: u64) -> usize {
    // Frames wait for the other CPUs' flush: one still writing through a
    // stale entry must not meet the frame's next owner.
    const CHUNK: usize = 32;
    let mut frames = [PhysAddr::new(0); CHUNK];
    let mut held = 0;
    let mut flush = tlb::Batch::new();
    let mut cleared = 0;
    backend::for_each_leaf(space.root(), start, end, |va, leaf| {
        // A device's BAR is not an allocator frame: its owner (`mem::mmio`)
        // unmaps it. A DMA leaf is one (`free_frame` returns it to the
        // pool), so it goes like any other.
        if !leaf.is_user_ram() {
            return aspace::Visit::Keep;
        }
        // Every frame held so far had its leaf cleared on an earlier visit
        // (this one's is cleared when the closure returns): flush, then free.
        if held == CHUNK {
            flush.finish();
            for &frame in frames.iter() {
                free_frame(frame);
            }
            held = 0;
        }
        flush.cover(va);
        frames[held] = leaf.frame;
        held += 1;
        cleared += 1;
        aspace::Visit::Clear
    });
    flush.finish();
    for &frame in &frames[..held] {
        free_frame(frame);
    }
    cleared
}

/// Move the mapping of `old_va` to `new_va` without copying the frame: the
/// physical frame, COW bit and protection move with the PTE. Used by `mremap`
/// to relocate a mapping (`new_va` must be unmapped). `Ok(false)` means the
/// source page was not resident; `Err(())` means the destination page tables
/// could not be allocated (the source was restored).
pub fn remap_page(space: AddressSpace, old_va: u64, new_va: u64) -> Result<bool, ()> {
    let root = space.root();
    let old_page = old_va & !(PAGE_SIZE - 1);
    let new_page = new_va & !(PAGE_SIZE - 1);
    match backend::leaf(root, old_page) {
        Some(leaf) if leaf.prot.user => {}
        _ => return Ok(false),
    }
    // Nothing else can have unmapped it in between (single-threaded remap).
    let Some(leaf) = backend::clear(root, old_page) else {
        return Ok(false);
    };
    tlb::shootdown(old_page, 1);
    if !map_page_in(space, new_page, leaf) {
        // The old page's tables are still there: putting it back allocates
        // nothing.
        let _ = backend::map(root, old_page, &leaf);
        tlb::shootdown(old_page, 1);
        return Err(());
    }
    Ok(true)
}
