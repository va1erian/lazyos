//! The suite's cases, in the order they run.

use super::*;

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    (
        "vfs_unlock_call_runs_without_the_table",
        call_runs_without_the_table,
    ),
    (
        "vfs_unlock_unopted_fs_keeps_the_table",
        unopted_fs_keeps_the_table,
    ),
    ("vfs_unlock_unmount_while_pinned", unmount_while_pinned),
    (
        "vfs_unlock_parked_call_spares_other_mounts",
        threads::parked_call_spares_other_mounts,
    ),
    (
        "vfs_unlock_parked_call_held_table_before",
        threads::parked_call_held_table_when_not_opted_in,
    ),
    (
        "vfs_unlock_walk_races_mount_unmount",
        walk::walk_races_mount_unmount,
    ),
    ("vfs_unlock_cached_walk_judges", walk::cached_walk_judges),
    (
        "vfs_unlock_rename_drops_cached_destination",
        walk::rename_drops_cached_destination,
    ),
    (
        "vfs_unlock_other_table_change_leaves_no_stale_entry",
        cross::other_table_change_leaves_no_stale_entry,
    ),
    (
        "vfs_unlock_remount_during_read_walk",
        layout::remount_during_read_walk,
    ),
    (
        "vfs_unlock_remount_during_stat_walk",
        layout::remount_during_stat_walk,
    ),
    (
        "vfs_unlock_unlink_across_remount",
        layout::unlink_across_remount,
    ),
    (
        "vfs_unlock_lookup_parked_across_mutation",
        stale::lookup_parked_across_mutation,
    ),
    (
        "vfs_unlock_lookup_straddles_mutation",
        stale::lookup_straddles_mutation,
    ),
    (
        "vfs_unlock_two_writers_one_file",
        stale::two_writers_one_file,
    ),
    (
        "vfs_unlock_rename_waits_for_checked_read",
        names::rename_waits_for_checked_read,
    ),
    (
        "vfs_unlock_unlink_waits_for_open",
        names::unlink_waits_for_open,
    ),
    (
        "vfs_unlock_open_checks_under_names",
        names::open_checks_under_names,
    ),
    (
        "vfs_unlock_created_then_swapped_unlocked",
        created::created_then_swapped_unlocked,
    ),
    (
        "vfs_unlock_created_then_swapped_locked",
        created::created_then_swapped_locked,
    ),
    ("vfs_unlock_ext2_read_waits", on_ext2::read_waits_on_ext2),
    ("vfs_unlock_ext2_write_waits", on_ext2::write_waits_on_ext2),
    ("vfs_unlock_ext2_open_waits", on_ext2::open_waits_on_ext2),
    (
        "vfs_unlock_overlay_read_waits",
        on_ext2::read_waits_on_overlay,
    ),
    (
        "vfs_unlock_rename_across_instances",
        across::rename_across_instances,
    ),
    (
        "vfs_unlock_other_instance_refused",
        across::other_instance_refused,
    ),
    ("vfs_unlock_ext2_soak", ext2_soak::ext2_names_soak),
    (
        "vfs_unlock_close_during_unlink",
        orphans::close_during_unlink,
    ),
    (
        "vfs_unlock_close_during_rename",
        orphans::close_during_rename,
    ),
    ("vfs_unlock_killed_close_reaps", orphans::killed_close_reaps),
    (
        "vfs_unlock_close_before_rmdir_moves",
        orphans::close_before_rmdir_moves,
    ),
    (
        "vfs_unlock_close_in_refused_rmdir",
        orphans::close_in_refused_rmdir,
    ),
    (
        "vfs_unlock_unlink_waits_for_registration",
        orphans::unlink_waits_for_registration,
    ),
    (
        "vfs_unlock_failed_rename_keeps_closed_file",
        orphans::failed_rename_keeps_closed_file,
    ),
    (
        "vfs_unlock_ext2_created_number_reused",
        on_ext2::created_number_reused,
    ),
    ("vfs_unlock_names_lock_soak", names_soak::names_lock_soak),
    ("vfs_unlock_soak_stalled_mount", threads::soak_stalled_mount),
];
