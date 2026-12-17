//! User address spaces: creation, copy-on-write fork, teardown and fault paths.

use super::*;

/// Create a fresh address space: a new PML4 sharing the kernel half (entries
/// above [`SHARED_WINDOW_INDEX`]) with the boot table, and an empty private
/// user window and shared-buffer window (see [`super::layout`]).
///
/// The shared-buffer window is per address space: a task's buffer mappings
/// live in its own subtree, built on its first mapping and freed by
/// [`free_user_table`]. Copying the entry from the active table (as an earlier
/// layout did) would hand a spawned child its parent's subtree, and with it
/// every buffer the parent had mapped, including a driver's DMA rings.
pub fn new_user_table() -> Option<AddressSpace> {
    // The frame allocator may hand back the root of a torn-down address
    // space: the generation tells the two apart, and `register` drops any
    // list the dead one left.
    let space = crate::arch::aspace::new_space(boot_space())?;
    vma::register(space);
    Some(space)
}

/// Map a page into a specific address space.
///
/// Each page is a poll point (`latency::window`): a screen-sized shared
/// buffer is hundreds of them in one syscall.
pub fn map_page_in(space: AddressSpace, va: u64, leaf: aspace::Leaf) -> bool {
    match try_map_page_in(space, va, leaf) {
        Ok(()) => true,
        Err(err) => {
            crate::serial_println!("map_page_in {va:#x} failed: {err:?}");
            false
        }
    }
}

/// [`map_page_in`] that says why it failed: [`aspace::MapError::NoFrames`]
/// means a page-table frame could not be allocated (out of memory), anything
/// else is a bad request. Prints nothing. The leaf alone decides what the
/// page allows: the tables above it never restrict it (issue #853).
pub fn try_map_page_in(
    space: AddressSpace,
    va: u64,
    leaf: aspace::Leaf,
) -> Result<(), aspace::MapError> {
    crate::arch::aspace::map(space, va, &leaf)
}

/// The program's page of `frame` with `prot`, as `kind`.
pub fn user_leaf(frame: PhysAddr, prot: vma::Prot, kind: aspace::Kind) -> aspace::Leaf {
    aspace::Leaf::new(frame, aspace::Prot::of_vma(prot), kind)
}

/// The present 4 KiB leaf of `va` in `table`, so the suite can change an
/// entry behind the TLB's back (a stale-entry control) or read where a page
/// went.
#[cfg(lazyos_tests)]
pub fn leaf_pte_for_test(space: AddressSpace, va: u64) -> Option<*mut u64> {
    backend::leaf_slot_for_test(space, va)
}

/// Switch the active address space.
pub fn switch_to(space: AddressSpace) {
    // With interrupts off from the write to the store, no handler on this
    // CPU sees the new table with the old space published, the one
    // `active_space` returns.
    crate::arch::irq::without(|| {
        // SAFETY: every space shares the boot table's kernel half
        // (`new_user_table`), and `space` is live while a task holds it.
        unsafe { crate::arch::aspace::activate(space) };
        // Published after the write: a CPU whose published space is no
        // longer `S` has left `S`, and (no PCID) its cached walks of `S`
        // with it, which is what lets `free_user_table` check no other CPU
        // still runs on a space it frees.
        crate::arch::cpu::local()
            .space
            .store(space.raw(), core::sync::atomic::Ordering::Release);
    });
}

/// Count the user data pages mapped in an address space: a diagnostic walk of
/// the private user window (shared COW pages count once per address space). This is the
/// per-address-space accounting hook, reported when a task is reaped and
/// available to tools alongside [`frame_stats`]; keeping a running per-table
/// count is not worth the bookkeeping yet.
pub fn user_table_frame_count(space: AddressSpace) -> usize {
    let end = (USER_PML4_ENTRIES as u64) << 39;
    backend::count_leaves(space, 0, end, |leaf| leaf.prot.user) as usize
}

/// Tear down an address space's user half: shared data frames lose a reference
/// (and return to the pool at zero) and page tables are released. Returns how
/// many frames reached reference count zero.
///
/// The private user window (PML4 entries `0..USER_PML4_ENTRIES`) is walked
/// and its frames released; the shared-buffer window's page tables are freed
/// (its leaves belong to the buffer registry); the kernel half is shared with
/// the boot table and never freed. The PML4 frame itself is released too,
/// so the caller must ensure no other task still uses `table` (e.g. threads
/// created with `clone(CLONE_VM)`).
pub fn free_user_table(space: AddressSpace) -> usize {
    // The page-table frames below go back to the pool with no shootdown:
    // sound only while no other CPU runs on `space` (an idle CPU sits on
    // the boot table; docs/architecture/smp.md, "Dying address spaces").
    // A CPU still on it would walk freed frames: refuse loudly.
    let others = super::tlb::others_on(space);
    assert!(
        others == 0,
        "mem: freeing page table {:#x} while CPUs {others:#x} still run on it",
        space.tables_id()
    );

    // Whatever user memory was charged against this space goes back to its
    // uid first (issue #265): every way a space dies (exit, a failed load, the
    // image `execve` replaced) comes through here, and a recycled PML4 frame
    // must not inherit a stale charge record.
    crate::quota::forget_address_space(space);
    // SAFETY: no CPU runs on `space` (checked above) and no other space
    // shares its user half: this is its last owner tearing it down. Device
    // leaves are not RAM and kernel aliases not ours: only user RAM is
    // released. The shared-buffer window's tables are this space's own
    // (`new_user_table`); the boot table's is never freed.
    let done = unsafe {
        backend::destroy(space, boot_space(), |leaf| {
            leaf.is_user_ram() && release_frame(leaf.frame) == Release::Pooled
        })
    };
    let mut released = done.pooled;
    if done.stale_window_leaves > 0 {
        crate::serial_println!(
            "mem: {} shared-buffer leaves outlived their mappings in {:#x}",
            done.stale_window_leaves,
            space.tables_id()
        );
    }
    // The address space no longer exists: take its file mappings and drop
    // its VMA list *before* the PML4 frame can be handed out again, so a
    // recycled frame never inherits a list (releasing a file's pages below
    // may park).
    let mappings = vma::take_file_mappings(space);
    // SAFETY: the tables below the root went above, no CPU runs on
    // `space` and nothing names it any more: its root is the last part.
    if unsafe { backend::free_root(space) } {
        released += 1;
    }
    // File mappings write back what shared stores changed (without waiting
    // for a busy volume: what is skipped stays dirty for the flusher) and let
    // go of the file's pages now that this space holds no references to them.
    super::filemap::released(mappings, false);
    released
}

/// The first address at or after `va` whose page table is present: `va`
/// itself when it is, else the start of the next region the
/// absent upper levels do not hide. `va` at or above the end of the lower half
/// comes back unchanged. For loops over a range that may be mostly holes (`mremap`).
pub fn populated_from(space: AddressSpace, va: u64) -> u64 {
    backend::next_populated(space, va)
}

/// The raw entries on `table`'s walk for `va`, PML4 first; the walk stops
/// (leaving zeros) at the first absent or huge entry. A diagnostic view for
/// fault reports: it never allocates or changes anything.
pub fn pte_chain(space: AddressSpace, va: u64) -> [u64; 4] {
    backend::chain(space, va)
}

/// Copy one 4 KiB frame through the physical-memory mapping.
pub(super) fn copy_frame(source: PhysAddr, destination: PhysAddr) {
    // Safety: both frames are mapped and exclusively owned by the caller.
    unsafe {
        core::ptr::copy_nonoverlapping(
            phys_view(source, PAGE_SIZE as usize),
            phys_view(destination, PAGE_SIZE as usize),
            PAGE_SIZE as usize,
        );
    }
}

/// Per-address-space accounting: `(vsz_bytes, resident_pages)`.
///
/// VSZ is the summed VMA length (what the process has reserved); resident
/// pages are the present 4 KiB user leaves (shared COW pages count once per
/// address space). This is the hook tools/tests use to report VSZ/RSS.
#[allow(dead_code)]
pub fn vma_stats(space: AddressSpace) -> (u64, usize) {
    let vsz = vma::list(space).iter().map(|vma| vma.len()).sum();
    (vsz, user_table_frame_count(space))
}
