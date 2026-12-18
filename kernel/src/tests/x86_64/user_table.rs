//! The x86-64 half of a fresh user table: its PML4 shares the kernel's
//! entries above the user window.

use crate::mem;
use crate::tests::*;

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
