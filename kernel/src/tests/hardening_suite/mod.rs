//! Regression tests for the findings of the review of the pull
//! requests that merged without a CodeRabbit pass. Each test is
//! written against the syscall or subsystem surface the bug was
//! reachable through, so it fails on the code as it was merged.
//! Covers user pointers, credential inheritance, task teardown,
//! display grant privilege, epoll nesting, ext2 short writes, and the
//! VFS search bit.

use super::*;
use crate::fs::ramfs::RamFs;
use crate::fs::vfs::{Filesystem, FsError, Id, Vfs};
use crate::ipc::credentials::{self, Cred};
use crate::ipc::{channels, handles, shared};
use crate::process::cred_op;
use crate::quota::{self, Resource};
use alloc::string::ToString;
use alloc::sync::Arc;
use libmessenger::{flags, Header, Parcel, VERSION};

/// Scratch user space for the tests that need real user mappings.
pub(in crate::tests) const SPACE: u64 = 0x0040_0000;

/// Room for a whole task-list snapshot (~90 KiB at 1024 slots) and the blocks
/// the tests place around it.
pub(in crate::tests) const SPACE_PAGES: u64 = 28;

const EPERM: i64 = 1;

const EFAULT: i64 = 14;

/// Two's-complement `-errno`, the syscall error encoding.
fn failed(code: i64) -> u64 {
    (code as u64).wrapping_neg()
}

/// An unprivileged session user: no capabilities.
fn alice() -> Cred {
    Cred::new(1000, 1000, 0, 0, 7)
}

/// Turns pointer validation on for the guard's lifetime. The suite's other
/// tests pass kernel buffers as "user" pointers, so validation is off by
/// default under `lazyos_tests`.
pub(in crate::tests) struct Strict(bool);

impl Strict {
    pub(in crate::tests) fn on() -> Strict {
        Strict(crate::user_ptr::set_trust_kernel_pointers(false))
    }
}

impl Drop for Strict {
    fn drop(&mut self) {
        crate::user_ptr::set_trust_kernel_pointers(self.0);
    }
}

/// Bring-up state: kernel task current, root credentials everywhere, no
/// handles, channels, buffers, quotas or display grant.
fn fresh() -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    crate::display::reset();
    channels::reset();
    shared::reset();
    quota::reset();
    for slot in 0..task::MAX_TASKS {
        handles::reset_for_task(slot);
        credentials::reset_for_task(slot);
    }
    Ok(())
}

/// Run `f` with [`SPACE`] mapped into a fresh address space installed as
/// CR3, exactly as a syscall from a user task would find it.
pub(in crate::tests) fn in_space<R>(f: impl FnOnce() -> Result<R, String>) -> Result<R, String> {
    let kernel = mem::active_space();
    let table = mem::new_user_table().ok_or("new_user_table failed")?;
    process::map_range(table, SPACE, SPACE + SPACE_PAGES * PAGE_SIZE).map_err(to_string)?;
    mem::switch_to(table);
    let outcome = f();
    mem::switch_to(kernel);
    mem::free_user_table(table);
    outcome
}

/// A kernel-heap buffer of `len` bytes filled with a canary.
fn canary(len: usize) -> Vec<u8> {
    vec![0xA5u8; len]
}

fn untouched(buffer: &[u8], what: &str) -> Result<(), String> {
    check!(
        buffer.iter().all(|byte| *byte == 0xA5),
        "{what} wrote through a kernel pointer"
    );
    Ok(())
}

mod epoll_and_fs;
mod fs_base_and_execve;
mod native_random;
mod overflow_guards;
mod pointer_validation;
mod teardown_and_credentials;
mod user_dos;
mod user_limits;

pub(super) use epoll_and_fs::*;
pub(super) use fs_base_and_execve::*;
pub(super) use native_random::*;
pub(super) use overflow_guards::*;
pub(super) use pointer_validation::*;
pub(super) use teardown_and_credentials::*;
pub(super) use user_dos::*;
pub(super) use user_limits::*;

pub(super) const CASES: &[(&str, Test)] = &[
    (
        "hardening_native_syscalls_reject_kernel_pointers",
        native_syscalls_reject_kernel_pointers,
    ),
    (
        "hardening_valid_user_buffers_still_work",
        valid_user_buffers_still_work,
    ),
    (
        "hardening_linux_abi_kernel_pointers_are_refused",
        linux_abi_kernel_pointers_are_refused,
    ),
    ("hardening_user_ptr_edge_cases", user_ptr_edge_cases),
    (
        "hardening_terminal_position_request_across_pieces",
        terminal_position_request_across_pieces,
    ),
    (
        "hardening_unterminated_path_is_refused",
        unterminated_path_is_refused,
    ),
    (
        "hardening_soak_user_ptr_validation",
        soak_user_ptr_validation,
    ),
    (
        "hardening_display_bad_pointers_leave_no_state",
        display_bad_pointers_leave_no_state,
    ),
    (
        "hardening_display_bind_requires_capability",
        display_bind_requires_capability,
    ),
    (
        "hardening_children_inherit_credentials",
        children_inherit_credentials,
    ),
    (
        "hardening_teardown_releases_fabric_state",
        teardown_releases_fabric_state,
    ),
    (
        "hardening_soak_teardown_generations",
        soak_teardown_generations,
    ),
    (
        "hardening_user_memory_quota_released_on_exit",
        user_memory_quota_released_on_exit,
    ),
    (
        "hardening_concurrent_clients_are_not_a_deadlock",
        concurrent_clients_are_not_a_deadlock,
    ),
    (
        "hardening_native_random_honours_counts_and_the_cap",
        native_random_honours_counts_and_the_cap,
    ),
    (
        "hardening_native_random_rejects_bad_buffers",
        native_random_rejects_bad_buffers,
    ),
    (
        "hardening_native_random_is_unique_and_balanced",
        native_random_is_unique_and_balanced,
    ),
    ("hardening_soak_native_random", native_random_soak),
    (
        "hardening_intern_service_names_are_bounded",
        intern_service_names_are_bounded,
    ),
    (
        "hardening_vfs_parent_directory_needs_search_bit",
        vfs_parent_directory_needs_search_bit,
    ),
    (
        "hardening_ext2_short_write_persists_and_owner_is_checked",
        ext2_short_write_persists_and_owner_is_checked,
    ),
    (
        "hardening_ext2_failed_write_does_not_expose_a_stale_block",
        ext2_failed_write_does_not_expose_a_stale_block,
    ),
    (
        "hardening_noncanonical_fs_base_is_rejected",
        noncanonical_fs_base_is_rejected,
    ),
    (
        "hardening_execve_failure_releases_address_space",
        execve_failure_releases_address_space,
    ),
    (
        "hardening_out_of_range_segment_is_refused_without_leaking",
        out_of_range_segment_is_refused_without_leaking,
    ),
    (
        "hardening_soak_ext2_short_writes_do_not_leak",
        soak_ext2_short_writes_do_not_leak,
    ),
    (
        "hardening_vectored_io_and_poll_reject_hostile_counts",
        vectored_io_and_poll_reject_hostile_counts,
    ),
    (
        "hardening_getrandom_is_bounded_and_checks_the_buffer",
        getrandom_is_bounded_and_checks_the_buffer,
    ),
    (
        "hardening_vectored_io_within_limits_still_works",
        vectored_io_within_limits_still_works,
    ),
    (
        "hardening_soak_bounded_user_counts",
        soak_bounded_user_counts,
    ),
    (
        "hardening_lseek_overflow_and_past_eof",
        lseek_overflow_and_past_eof,
    ),
    ("hardening_native_heap_has_room", native_heap_has_room),
    (
        "hardening_user_pointer_field_offsets_do_not_overflow",
        user_pointer_field_offsets_do_not_overflow,
    ),
    (
        "hardening_user_ptr_field_helpers_check_overflow",
        user_ptr_field_helpers_check_overflow,
    ),
    (
        "hardening_huge_memory_ranges_return_fast",
        huge_memory_ranges_return_fast,
    ),
    (
        "hardening_mremap_is_bounded_by_the_mmap_area",
        mremap_is_bounded_by_the_mmap_area,
    ),
    (
        "hardening_unmap_range_skips_device_leaves",
        unmap_range_skips_device_leaves,
    ),
    ("hardening_soak_sparse_huge_ranges", soak_sparse_huge_ranges),
    (
        "hardening_mmap_family_rejects_overflowing_lengths",
        mmap_family_rejects_overflowing_lengths,
    ),
    // Last: on the code as merged this one recurses until the kernel stack
    // overflows, which would take the rest of the suite with it.
    (
        "hardening_epoll_rejects_self_and_cyclic_registration",
        epoll_rejects_self_and_cyclic_registration,
    ),
    // Also crashes the kernel before this PR's `depth_above` fix: keep it
    // last too, right after the sibling test above.
    (
        "hardening_epoll_rejects_bottom_up_growth",
        epoll_rejects_bottom_up_growth,
    ),
];
