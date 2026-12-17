//! Frame distinctness/alignment, the shared kernel half of a fresh
//! user table, and copy-on-write fork (including a soak loop).

use super::*;

/// `alloc_frame` hands out distinct, 4 KiB-aligned frames outside low memory.
///
/// #54 replaces the bump allocator; keep this on the public API only, and
/// add counter assertions (e.g. `allocated()`) in a new test here.
pub fn frames_distinct_aligned() -> Result<(), String> {
    let mut seen: Vec<u64> = Vec::new();
    for index in 0..64 {
        let phys = mem::alloc_frame()
            .ok_or_else(|| format!("frame {index}: alloc_frame returned None"))?;
        let address = phys.as_u64();
        check!(
            address & 0xfff == 0,
            "frame {index} {address:#x} is not 4 KiB aligned"
        );
        check!(
            address >= 0x10_0000,
            "frame {index} {address:#x} is in low memory"
        );
        check!(
            !seen.contains(&address),
            "frame {index} {address:#x} was handed out twice"
        );
        seen.push(address);
    }
    Ok(())
}

/// `alloc_zeroed_frame` maps a clear frame readable/writable via `phys_view`.
pub fn zeroed_frame_clear() -> Result<(), String> {
    let phys = mem::alloc_zeroed_frame().ok_or("alloc_zeroed_frame returned None")?;
    let ptr = mem::phys_view(phys, crate::mem::PAGE_SIZE as usize);
    for i in 0..4096usize {
        // Safety: the frame is freshly allocated and mapped writable.
        let byte = unsafe { ptr.add(i).read_volatile() };
        check!(byte == 0, "zeroed frame byte {i} is {byte:#x}");
    }
    for i in (0..4096).step_by(64) {
        // Safety: as above.
        unsafe { ptr.add(i).write_volatile((i & 0xff) as u8) };
    }
    for i in (0..4096).step_by(64) {
        // Safety: as above.
        let got = unsafe { ptr.add(i).read_volatile() };
        check!(
            got == (i & 0xff) as u8,
            "frame round-trip at {i} got {got:#x}"
        );
    }
    Ok(())
}

/// A fresh user table shares every kernel-half PML4 entry and has an empty
/// user half.
pub fn user_table_shares_kernel_half() -> Result<(), String> {
    let table = mem::new_user_table().ok_or("new_user_table returned None")?;
    let kernel = mem::active_space();
    // Safety: both are live PML4 frames mapped through the physical map.
    let kernel_entries = unsafe {
        core::slice::from_raw_parts(
            mem::phys_view(
                crate::arch::aspace::root_for_test(kernel),
                crate::mem::PAGE_SIZE as usize,
            )
            .cast::<u64>(),
            512,
        )
    };
    // Safety: as above.
    let user_entries = unsafe {
        core::slice::from_raw_parts(
            mem::phys_view(
                crate::arch::aspace::root_for_test(table),
                crate::mem::PAGE_SIZE as usize,
            )
            .cast::<u64>(),
            512,
        )
    };
    // The private user window starts empty; everything above it (the
    // shared-buffer window and the kernel half) is the kernel's.
    for index in 0..mem::USER_PML4_ENTRIES {
        check!(
            user_entries[index] & PTE_PRESENT == 0,
            "new user table entry {index} is present: {:#x}",
            user_entries[index]
        );
    }
    for index in mem::USER_PML4_ENTRIES..512 {
        check!(
            user_entries[index] == kernel_entries[index],
            "PML4 entry {index} differs: kernel {:#x}, new table {:#x}",
            kernel_entries[index],
            user_entries[index]
        );
    }
    // The heap and the physical map live in the shared kernel half.
    let heap = (mem::HEAP_START >> 39 & 0x1ff) as usize;
    check!(
        user_entries[heap] & PTE_PRESENT != 0,
        "heap entry {heap} missing"
    );
    mem::free_user_table(table);
    Ok(())
}

/// COW fork: clone marks both sides read-only; the first writer gets a
/// private copy with the original contents, and the last one left keeps the
/// shared frame, made writable in place (the refcount-1 shortcut, P6.6).
pub fn cow_clone_copies_on_write() -> Result<(), String> {
    let parent = mem::new_user_table().ok_or("new_user_table failed")?;
    let pages = process::map_range(parent, TEST_VA, TEST_VA + 2 * 4096).map_err(to_string)?;
    check!(
        pages.len() == 2,
        "map_range mapped {} pages, expected 2",
        pages.len()
    );
    for (index, (_, phys)) in pages.iter().enumerate() {
        fill_frame(*phys, page_seed(0, index));
    }

    let child = mem::clone_user_table(parent).ok_or("clone_user_table failed")?;
    for (index, (va, parent_phys)) in pages.iter().enumerate() {
        let parent_entry =
            raw_entry(parent, *va).ok_or_else(|| format!("parent lost page {index}"))?;
        let child_entry =
            raw_entry(child, *va).ok_or_else(|| format!("child missing page {index}"))?;
        check!(
            parent_entry & PTE_WRITABLE == 0 && parent_entry & COW_BIT != 0,
            "parent page {index} is not COW read-only after clone: {parent_entry:#x}"
        );
        check!(
            child_entry & PTE_WRITABLE == 0 && child_entry & COW_BIT != 0,
            "child page {index} is not COW read-only after clone: {child_entry:#x}"
        );
        check!(
            child_entry & PTE_ADDR == *parent_phys,
            "child page {index} does not share the parent frame"
        );
    }

    for (index, (va, shared_phys)) in pages.iter().enumerate() {
        let seed = page_seed(0, index);
        check!(
            mem::cow_fault(child, *va),
            "cow_fault failed on the child, page {index}"
        );
        let child_phys = frame_of(child, *va)?;
        check!(
            child_phys != *shared_phys,
            "child page {index} still shares the parent frame"
        );
        check!(
            frame_matches(child_phys, seed),
            "child copy of page {index} is corrupted"
        );
        check!(
            frame_matches(*shared_phys, seed),
            "parent frame for page {index} changed"
        );

        check!(
            mem::frame_refcount(PhysAddr::new(*shared_phys)) == 1,
            "page {index}: the shared frame kept {} references after the child's copy",
            mem::frame_refcount(PhysAddr::new(*shared_phys))
        );
        check!(
            mem::cow_fault(parent, *va),
            "cow_fault failed on the parent, page {index}"
        );
        let parent_phys = frame_of(parent, *va)?;
        let parent_entry = raw_entry(parent, *va).ok_or("parent lost the page")?;
        check!(
            parent_phys == *shared_phys
                && parent_entry & PTE_WRITABLE != 0
                && parent_entry & COW_BIT == 0,
            "parent page {index}, the frame's last owner, was copied or left read-only: {parent_entry:#x}"
        );
        check!(
            frame_matches(parent_phys, seed),
            "parent page {index} is corrupted"
        );
    }

    // A write through the child's private copy must not reach the parent.
    let (va, _) = pages[0];
    let child_phys = frame_of(child, va)?;
    let scratch = mem::phys_view(PhysAddr::new(child_phys), crate::mem::PAGE_SIZE as usize);
    // Safety: the frame is private to the child at this point.
    unsafe { scratch.write_volatile(0xEE) };
    check!(
        frame_matches(frame_of(parent, va)?, page_seed(0, 0)),
        "writing the child copy modified the parent"
    );
    Ok(())
}

/// Soak: 500 fork/COW/write cycles, both directions, with progress and a
/// cycle-budget verdict. The runner's wall-clock timeout is the second bound.
pub fn soak_cow_fork_churn() -> Result<(), String> {
    const ITERATIONS: u32 = 500;
    const PAGES: u64 = 3;
    /// A deliberately generous ceiling (roughly a minute of wall clock);
    /// the loop is expected to take well under a second even under TCG.
    const MAX_CYCLES: u64 = 200_000_000_000;

    let start = crate::arch::time::cycles();
    for iteration in 0..ITERATIONS {
        let parent = mem::new_user_table()
            .ok_or_else(|| format!("iteration {iteration}: new_user_table failed"))?;
        let pages = process::map_range(parent, TEST_VA, TEST_VA + PAGES * 4096)
            .map_err(|error| format!("iteration {iteration}: {error}"))?;
        for (index, (_, phys)) in pages.iter().enumerate() {
            fill_frame(*phys, page_seed(iteration, index));
        }

        let child = mem::clone_user_table(parent)
            .ok_or_else(|| format!("iteration {iteration}: clone_user_table failed"))?;
        for (index, (va, shared_phys)) in pages.iter().enumerate() {
            let seed = page_seed(iteration, index);
            check!(
                mem::cow_fault(child, *va),
                "iteration {iteration}: child cow_fault failed, page {index}"
            );
            let child_phys = frame_of(child, *va)?;
            check!(
                child_phys != *shared_phys,
                "iteration {iteration}: child page {index} not copied"
            );
            check!(
                frame_matches(child_phys, seed),
                "iteration {iteration}: child copy of page {index} corrupted"
            );

            check!(
                mem::cow_fault(parent, *va),
                "iteration {iteration}: parent cow_fault failed, page {index}"
            );
            let parent_phys = frame_of(parent, *va)?;
            check!(
                parent_phys == *shared_phys && parent_phys != child_phys,
                "iteration {iteration}: parent page {index} (sole owner) was copied"
            );
            check!(
                frame_matches(parent_phys, seed),
                "iteration {iteration}: parent page {index} corrupted"
            );
        }
        if iteration % 100 == 0 {
            crate::trace::test!(
                "mem_soak_cow_fork_churn:PROGRESS:iteration {iteration}/{ITERATIONS}"
            );
        }
    }
    let cycles = crate::arch::time::cycles().wrapping_sub(start);
    crate::trace::test!(
        "mem_soak_cow_fork_churn:INFO:iterations={ITERATIONS} pages={PAGES} cycles={cycles}"
    );
    check!(
        cycles < MAX_CYCLES,
        "soak used {cycles} cycles, over the {MAX_CYCLES} budget"
    );
    Ok(())
}

/// The refcount-1 shortcut (P6.6), 2000 times: a forked child that exits
/// without writing leaves the parent the only owner of each shared frame, so
/// the parent's write fault makes the page writable in place: same frame,
/// contents intact, no frame allocated, nothing leaked across the churn.
pub fn cow_sole_owner_keeps_frame() -> Result<(), String> {
    // Measured after one warm-up round: the first may carve heap slabs.
    let mut free_before = 0;
    for iteration in 0..2000u32 {
        if iteration == 1 {
            free_before = mem::frame_stats().free;
        }
        let parent = mem::new_user_table().ok_or("new_user_table failed")?;
        let pages = process::map_range(parent, TEST_VA, TEST_VA + 2 * 4096).map_err(to_string)?;
        for (index, (_, phys)) in pages.iter().enumerate() {
            fill_frame(*phys, page_seed(iteration, index));
        }
        let child = mem::clone_user_table(parent).ok_or("clone_user_table failed")?;
        mem::free_user_table(child);
        for (index, (va, phys)) in pages.iter().enumerate() {
            check!(
                mem::frame_refcount(PhysAddr::new(*phys)) == 1,
                "iteration {iteration}: page {index} still shared after the child left"
            );
            let allocated = mem::frame_stats().allocated;
            check!(
                mem::cow_fault(parent, *va),
                "iteration {iteration}: cow_fault failed, page {index}"
            );
            check!(
                mem::frame_stats().allocated == allocated,
                "iteration {iteration}: the sole owner's fault allocated a frame"
            );
            let entry = raw_entry(parent, *va).ok_or("the page vanished")?;
            check!(
                entry & PTE_ADDR == *phys && entry & PTE_WRITABLE != 0 && entry & COW_BIT == 0,
                "iteration {iteration}: page {index} entry {entry:#x} after the fault"
            );
            check!(
                frame_matches(*phys, page_seed(iteration, index)),
                "iteration {iteration}: page {index} corrupted"
            );
        }
        mem::free_user_table(parent);
    }
    let free_after = mem::frame_stats().free;
    check!(
        free_after == free_before,
        "{free_before} frames free before the churn, {free_after} after"
    );
    Ok(())
}
