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
    let phys = alloc_zeroed_frame()?;
    let boot = boot_table();
    // Safety: the boot table and the new frame are reachable through the
    // physical-memory map.
    unsafe {
        let kernel = entry_table(boot);
        let table = entry_table(phys);
        for i in SHARED_WINDOW_INDEX + 1..512 {
            core::ptr::write_volatile(table.add(i), core::ptr::read_volatile(kernel.add(i)));
        }
    }
    // The frame allocator may hand back a PML4 of a torn-down address space;
    // `register` resets any stale VMA list keyed by that physical address.
    let space = AddressSpace::from_root(phys);
    vma::register(space);
    Some(space)
}

/// Map a page into a specific page table.
///
/// Each page is a poll point (`latency::window`): a screen-sized shared
/// buffer is hundreds of them in one syscall.
pub fn map_page_in(
    space: AddressSpace,
    virt: VirtAddr,
    phys: PhysAddr,
    flags: PageTableFlags,
) -> bool {
    match try_map_page_in(space, virt, phys, flags) {
        Ok(()) => true,
        Err(err) => {
            crate::serial_println!("map_page_in {:#x} failed: {:?}", virt.as_u64(), err);
            false
        }
    }
}

/// [`map_page_in`] that says why it failed: `FrameAllocationFailed` means a
/// page-table frame could not be allocated (out of memory), anything else is a
/// bad request. Prints nothing.
pub fn try_map_page_in(
    space: AddressSpace,
    virt: VirtAddr,
    phys: PhysAddr,
    flags: PageTableFlags,
) -> Result<(), MapToError<Size4KiB>> {
    let table = space.root();
    crate::latency::window::poll_point();
    let offset = physical_offset();
    let table_virt = phys_view(table, PAGE_SIZE as usize).cast::<PageTable>();
    // Safety: `table` is a PML4 frame we own.
    let level_4 = unsafe { &mut *table_virt };
    // Safety: `offset` is the kernel's physical memory mapping offset, which
    // covers every frame `level_4` and its descendants can name.
    let mut mapper = unsafe { OffsetPageTable::new(level_4, offset) };
    let mut frames = GlobalFrames;
    let page = Page::<Size4KiB>::containing_address(virt);
    let frame = PhysFrame::containing_address(phys.into());
    // The leaf alone decides what the page may do: its parents are always writable (and user-accessible
    // for a user page). `map_to` would derive them from the leaf, and the first read-only leaf (a moved
    // copy-on-write page, a read-faulted `PROT_READ` or shared file page) in a region nothing had touched
    // would create read-only parents that no later in-place change of the leaf (`cow_resolve`, `mprotect`)
    // looks at: the store then faults again with a writable leaf, which nothing resolves (issue #853).
    // An existing parent that lacks a flag has it added, so a table an older kernel built heals as well.
    let parents = PageTableFlags::PRESENT
        | PageTableFlags::WRITABLE
        | (flags & PageTableFlags::USER_ACCESSIBLE);
    // Safety: the virtual page is not otherwise mapped in this table.
    let flush =
        unsafe { mapper.map_to_with_table_flags(page, frame, flags, parents, &mut frames) }?;
    flush.flush();
    Ok(())
}

/// Makes the table entries above `va`'s leaf in `table` writable where they are not, for a leaf that has
/// just become writable in place (a COW copy or a sole owner's shortcut, an `mprotect`, a shared file page's
/// first store). A CPU takes the lowest R/W bit of the whole walk, so a read-only parent under a writable
/// leaf is a store that faults again with nothing left to resolve (issue #853).
///
/// Defence in depth, not a migration: [`try_map_page_in`] creates every parent writable, so no table this
/// kernel builds has a read-only one (and no page table survives a reboot). This keeps the in-place paths
/// from depending on that: a future mapping path, or a bug in one, cannot turn a COW fault into a SIGSEGV.
/// Only entries of a user walk are touched (user-accessible, not huge). Flushes `va` when it changed anything.
///
/// # Safety
/// `table` must be a live address space whose lower levels are stable for the call.
pub(super) unsafe fn make_walk_writable(table: PhysAddr, va: u64) {
    let mut phys = table;
    let mut changed = false;
    for shift in [39u64, 30, 21] {
        let slot = entry_table(phys).add(((va >> shift) & 0x1ff) as usize);
        let entry = *slot;
        if entry & PTE_PRESENT == 0
            || entry & PTE_USER == 0
            || (shift != 39 && entry & PTE_HUGE != 0)
        {
            break;
        }
        if entry & PTE_WRITABLE == 0 {
            *slot = entry | PTE_WRITABLE;
            changed = true;
        }
        phys = PhysAddr::new(entry & PTE_ADDR);
    }
    if changed {
        // Local on purpose: parents only loosen (mem/tlb.rs).
        x86_64::instructions::tlb::flush(VirtAddr::new(va));
    }
}

/// The present 4 KiB leaf of `va` in `table`, so the suite can change an
/// entry behind the TLB's back (a stale-entry control) or read where a page
/// went.
#[cfg(lazyos_tests)]
pub fn leaf_pte_for_test(space: AddressSpace, va: u64) -> Option<*mut u64> {
    let table = space.root();
    // SAFETY: `leaf_entry` only walks present, non-huge levels of `table`.
    unsafe { leaf_entry(table, va) }
}

/// Switch the active address space.
pub fn switch_to(space: AddressSpace) {
    let table = space.root();
    // With interrupts off from the write to the store, no handler on this
    // CPU sees the new table with the old space published, the one
    // `active_space` returns.
    crate::arch::irq::without(|| {
        // Safety: `table` is a valid PML4 whose kernel entries match the current one.
        unsafe {
            Cr3::write(
                PhysFrame::containing_address(table.into()),
                x86_64::registers::control::Cr3Flags::empty(),
            );
        }
        // Published after the write: a CPU whose published space is no
        // longer `S` has left `S`, and (no PCID) its cached walks of `S`
        // with it, which is what lets `free_user_table` check no other CPU
        // still runs on a space it frees.
        crate::arch::cpu::local()
            .space
            .store(space.raw(), core::sync::atomic::Ordering::Release);
    });
}

// Copy-on-write: a software bit in the (otherwise unused) page-table entry flags
// marking a shared, read-only user page. The first writer gets a private copy.
pub(super) const COW_BIT: u64 = 1 << 9;
pub(super) use pte::{
    ADDR as PTE_ADDR, HUGE as PTE_HUGE, NX as PTE_NX, PRESENT as PTE_PRESENT, USER as PTE_USER,
    WRITABLE as PTE_WRITABLE,
};

/// View a page table/frame as an array of raw 64-bit entries.
///
/// # Safety
/// `phys` must be mapped and large enough for the accesses made.
pub(super) unsafe fn entry_table(phys: PhysAddr) -> *mut u64 {
    pte::table(phys)
}

/// Count the user data pages mapped in an address space: a diagnostic walk of
/// the private user window (shared COW pages count once per address space). This is the
/// per-address-space accounting hook, reported when a task is reaped and
/// available to tools alongside [`frame_stats`]; keeping a running per-table
/// count is not worth the bookkeeping yet.
pub fn user_table_frame_count(space: AddressSpace) -> usize {
    let table = space.root();
    // Safety: `table` is a PML4 we own.
    unsafe {
        let p4 = entry_table(table);
        (0..USER_PML4_ENTRIES)
            .map(|index| *p4.add(index))
            .filter(|entry| entry & PTE_PRESENT != 0)
            .map(|entry| count_leaves(entry & PTE_ADDR, 3))
            .sum()
    }
}

/// Count present 4 KiB user leaves below a page table of `level`.
///
/// # Safety
/// `phys` must be a page table of `level`.
pub(super) unsafe fn count_leaves(phys: u64, level: u8) -> usize {
    crate::latency::window::poll_point();
    let mut count = 0;
    let entries = entry_table(PhysAddr::new(phys));
    for i in 0..512 {
        let entry = *entries.add(i);
        if entry & PTE_PRESENT == 0 {
            continue;
        }
        if level == 1 {
            if entry & PTE_USER != 0 {
                count += 1;
            }
        } else if entry & PTE_HUGE == 0 {
            count += count_leaves(entry & PTE_ADDR, level - 1);
        }
    }
    count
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
    let table = space.root();
    // The page-table frames below go back to the pool with no shootdown:
    // sound only while no other CPU runs on `table` (an idle CPU sits on
    // the boot table; docs/architecture/smp.md, "Dying address spaces").
    // A CPU still on it would walk freed frames: refuse loudly.
    let others = crate::arch::smp::others_on(space);
    assert!(
        others == 0,
        "mem: freeing page table {:#x} while CPUs {others:#x} still run on it",
        table.as_u64()
    );

    // Whatever user memory was charged against this space goes back to its
    // uid first (issue #265): every way a space dies (exit, a failed load, the
    // image `execve` replaced) comes through here, and a recycled PML4 frame
    // must not inherit a stale charge record.
    crate::quota::forget_address_space(space);
    let mut released = 0;
    // Safety: `table` is a PML4 we own and are tearing down.
    unsafe {
        let p4 = entry_table(table);
        for index in 0..USER_PML4_ENTRIES {
            let entry = *p4.add(index);
            if entry & PTE_PRESENT != 0 {
                released += free_table(entry & PTE_ADDR, 3);
            }
        }
        // The shared-buffer window's tables are this address space's own
        // (`new_user_table`); the boot table's, which no user table names, is
        // never freed.
        let window = *p4.add(SHARED_WINDOW_INDEX);
        let boot = *entry_table(boot_table()).add(SHARED_WINDOW_INDEX);
        if window & PTE_PRESENT != 0 && window & PTE_ADDR != boot & PTE_ADDR {
            let stale = free_window_tables(PhysAddr::new(window & PTE_ADDR));
            if stale > 0 {
                crate::serial_println!(
                    "mem: {stale} shared-buffer leaves outlived their mappings in {:#x}",
                    table.as_u64()
                );
            }
        }
    }
    // The address space no longer exists: take its file mappings and drop
    // its VMA list *before* the PML4 frame can be handed out again, so a
    // recycled frame never inherits a list (releasing a file's pages below
    // may park).
    let mappings = vma::take_file_mappings(space);
    if release_frame(table) == Release::Pooled {
        released += 1;
    }
    // File mappings write back what shared stores changed (without waiting
    // for a busy volume: what is skipped stays dirty for the flusher) and let
    // go of the file's pages now that this space holds no references to them.
    super::filemap::released(mappings, false);
    released
}

/// Release the page tables and data frames below a table of `level`
/// (3=PDPT .. 1=PT), then the table at `phys` itself. Returns the number of
/// frames that reached reference count zero.
///
/// # Safety
/// `phys` must be a page table of `level` that no other address space uses.
pub(super) unsafe fn free_table(phys: u64, level: u8) -> usize {
    // A large address space is thousands of frames (`latency::window`).
    crate::latency::window::poll_point();
    let mut released = 0;
    let entries = entry_table(PhysAddr::new(phys));
    for i in 0..512 {
        let entry = *entries.add(i);
        if entry & PTE_PRESENT == 0 {
            continue;
        }
        if level == 1 {
            // A leaf: drop one reference. Non-user leaves are kernel aliases
            // and must not be touched.
            if entry & PTE_USER != 0
                && entry & pte::MMIO == 0
                && release_frame(PhysAddr::new(entry & PTE_ADDR)) == Release::Pooled
            {
                released += 1;
            }
        } else if entry & PTE_HUGE == 0 {
            released += free_table(entry & PTE_ADDR, level - 1);
        } else {
            crate::serial_println!("mem: ignoring huge page at {:#x}", entry & PTE_ADDR);
        }
    }
    if release_frame(PhysAddr::new(phys)) == Release::Pooled {
        released += 1;
    }
    released
}

/// Walk `table` to the 4 KiB leaf for `va`, returning a pointer to its entry.
/// `None` means the path is absent or a huge page covers `va`; this never
/// allocates, so callers that need a page mapped go through [`map_page_in`].
///
/// # Safety
/// `table` must be a live PML4 whose lower levels are stable for the duration
/// of the returned pointer's use (no concurrent address-space teardown).
pub(super) unsafe fn leaf_entry(table: PhysAddr, va: u64) -> Option<*mut u64> {
    let index = |shift: u64| ((va >> shift) & 0x1ff) as usize;
    let p4 = entry_table(table);
    let e4 = *p4.add(index(39));
    if e4 & PTE_PRESENT == 0 {
        return None;
    }
    let p3 = entry_table(PhysAddr::new(e4 & PTE_ADDR));
    let e3 = *p3.add(index(30));
    if e3 & PTE_PRESENT == 0 || e3 & PTE_HUGE != 0 {
        return None;
    }
    let p2 = entry_table(PhysAddr::new(e3 & PTE_ADDR));
    let e2 = *p2.add(index(21));
    if e2 & PTE_PRESENT == 0 || e2 & PTE_HUGE != 0 {
        return None;
    }
    let p1 = entry_table(PhysAddr::new(e2 & PTE_ADDR));
    let entry = p1.add(index(12));
    if *entry & PTE_PRESENT == 0 {
        return None;
    }
    Some(entry)
}

/// The first address after `va`'s page that a walk of `table` cannot rule
/// out as empty: `va` itself when its page table (the PT level) is present,
/// otherwise the start of the next region whose absent (or huge, which the
/// 4 KiB walkers never touch) PML4, PDPT or PD entry hides it. A range walker
/// steps with this so an 8 TiB reservation with nothing resident costs a few
/// table reads, not two billion lookups.
///
/// # Safety
/// `table` must be a live PML4 whose lower levels are stable for the call,
/// and `va` must lie below `USER_END` (the PML4 index is then a user
/// entry, the shared window's included).
pub(super) unsafe fn skip_absent(table: PhysAddr, va: u64) -> u64 {
    let mut phys = table;
    for shift in [39u32, 30, 21] {
        let entry = *entry_table(phys).add(((va >> shift) & 0x1ff) as usize);
        if entry & PTE_PRESENT == 0 || (shift < 39 && entry & PTE_HUGE != 0) {
            let span = 1u64 << shift;
            return (va & !(span - 1)) + span;
        }
        phys = PhysAddr::new(entry & PTE_ADDR);
    }
    va
}

/// The first address at or after `va` whose page table is present: `va`
/// itself when it is, else the start of the next region the
/// absent upper levels do not hide. `va` at or above the end of the lower half
/// comes back unchanged. For loops over a range that may be mostly holes (`mremap`).
pub fn populated_from(space: AddressSpace, va: u64) -> u64 {
    let table = space.root();
    if va >= USER_END {
        return va;
    }
    // Safety: `table` is the live address space of the calling task, whose
    // tables only that task changes; `va < USER_END`.
    unsafe { skip_absent(table, va) }
}

/// The raw entries on `table`'s walk for `va`, PML4 first; the walk stops
/// (leaving zeros) at the first absent or huge entry. A diagnostic view for
/// fault reports: it never allocates or changes anything.
pub fn pte_chain(space: AddressSpace, va: u64) -> [u64; 4] {
    let table = space.root();
    let mut chain = [0u64; 4];
    let mut phys = table;
    for (level, shift) in [39u64, 30, 21, 12].into_iter().enumerate() {
        // Safety: `phys` is `table` or a present, non-huge entry's target
        // read on the previous iteration, so it names a live page table.
        let entry = unsafe { *entry_table(phys).add(((va >> shift) & 0x1ff) as usize) };
        chain[level] = entry;
        if entry & PTE_PRESENT == 0 || (level > 0 && entry & PTE_HUGE != 0) {
            break;
        }
        phys = PhysAddr::new(entry & PTE_ADDR);
    }
    chain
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

/// Page-table flags for a VMA protection value. Absent `EXEC` maps as NX
/// (`init` enables EFER.NXE), so stacks, heaps and anonymous memory default to
/// non-executable.
pub fn prot_flags(prot: vma::Prot) -> PageTableFlags {
    let mut flags = PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE;
    if prot.has_write() {
        flags |= PageTableFlags::WRITABLE;
    }
    if !prot.has_exec() {
        flags |= PageTableFlags::NO_EXECUTE;
    }
    flags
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
