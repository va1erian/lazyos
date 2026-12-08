//! VFS core (issue #98).

use super::*;
use crate::fs::ramfs::RamFs;
use crate::fs::vfs::{self, FileKind, FsError, Id, Meta, Path, Vfs};
use alloc::sync::Arc;

/// A fresh VFS with ramfs mounted at `/`.
fn ram_vfs() -> Vfs {
    let vfs = Vfs::new();
    vfs.mount(
        "/",
        Arc::new(RamFs::new()),
        crate::fs::vfs::MountFlags::default(),
    )
    .expect("mount ramfs at /");
    vfs
}

/// Friendly, debuggable conversion for `?` in tests.
fn fs_error(error: FsError) -> String {
    format!("{} ({error:?})", error.message())
}

mod alias_mount;
mod alias_names;
mod attrs;
mod fat_corruption;
pub(super) mod fat_image;
mod fat_lfn;
mod ramfs_and_permissions;
mod ramfs_limits;
mod ramfs_quota;
mod ramfs_shrink;
mod ramfs_slack;
mod traversal_and_cache;

pub(super) use alias_mount::*;
pub(super) use alias_names::*;
pub(super) use attrs::*;
pub(super) use fat_corruption::*;
pub(super) use fat_lfn::*;
pub(super) use ramfs_and_permissions::*;
pub(super) use ramfs_limits::*;
pub(super) use ramfs_quota::*;
pub(super) use ramfs_shrink::*;
pub(super) use ramfs_slack::*;
pub(super) use traversal_and_cache::*;

pub(super) const CASES: &[(&str, Test)] = &[
    ("fs_path_resolution_and_mounts", path_resolution_and_mounts),
    (
        "fs_ramfs_create_write_read_rename_unlink",
        ramfs_create_write_read_rename_unlink,
    ),
    (
        "fs_permission_matrix_owner_group_other",
        permission_matrix_owner_group_other,
    ),
    ("fs_traversal_and_sticky_bits", traversal_and_sticky_bits),
    ("fs_cache_invalidation", cache_invalidation),
    ("fs_alias_mount_caches_agree", alias_mount_caches_agree),
    ("fs_alias_mount_cache_soak", alias_mount_cache_soak),
    (
        "fs_alias_mount_survives_unmount",
        alias_mount_survives_unmount,
    ),
    (
        "fs_alias_mount_open_files_are_one_file",
        alias_mount_open_files_are_one_file,
    ),
    ("fs_alias_names_follow_renames", alias_names_follow_renames),
    (
        "fs_alias_holders_use_canonical_names",
        alias_holders_use_canonical_names,
    ),
    (
        "fs_alias_open_unlink_recreate_soak",
        alias_open_unlink_recreate_soak,
    ),
    ("fs_fat_read_only_erofs", fat_read_only_erofs),
    ("fs_getdents64_ramfs_directory", getdents64_ramfs_directory),
    (
        "fs_fat_malformed_geometry_rejected",
        fat_malformed_geometry_rejected,
    ),
    (
        "fs_fat_partition_bounds_checked",
        fat_partition_bounds_checked,
    ),
    (
        "fs_fat_chain_pointers_validated",
        fat_chain_pointers_validated,
    ),
    (
        "fs_fat_chain_length_and_size_bounded",
        fat_chain_length_and_size_bounded,
    ),
    (
        "fs_fat_volume_uses_its_own_device",
        fat_volume_uses_its_own_device,
    ),
    (
        "fs_ramfs_rename_same_path_and_cycles",
        ramfs_rename_same_path_and_cycles,
    ),
    ("fs_ramfs_byte_cap_enospc", ramfs_byte_cap_enospc),
    ("fs_ramfs_node_cap_enospc", ramfs_node_cap_enospc),
    ("fs_ramfs_soak_fill_and_drain", ramfs_soak_fill_and_drain),
    (
        "fs_ramfs_scratch_stages_a_package",
        ramfs_scratch_stages_a_package,
    ),
    ("fs_ramfs_per_uid_caps", ramfs_per_uid_caps),
    (
        "fs_ramfs_chown_moves_the_charge",
        ramfs_chown_moves_the_charge,
    ),
    ("fs_ramfs_per_uid_soak", ramfs_per_uid_soak),
    (
        "fs_ramfs_shrink_returns_the_heap",
        ramfs_shrink_returns_the_heap,
    ),
    ("fs_ramfs_shrink_soak", ramfs_shrink_soak),
    (
        "fs_ramfs_appends_grow_geometrically",
        ramfs_appends_grow_geometrically,
    ),
    (
        "fs_ramfs_appends_reach_the_cap",
        ramfs_appends_reach_the_cap,
    ),
    (
        "fs_ramfs_slack_trimmed_for_owner_cap",
        ramfs_slack_trimmed_for_owner_cap,
    ),
    (
        "fs_ramfs_slack_owner_cap_spares_others",
        ramfs_slack_owner_cap_spares_others,
    ),
    ("fs_ramfs_slack_soak", ramfs_slack_soak),
    (
        "fs_ramfs_shrink_charges_what_is_held",
        ramfs_shrink_charges_what_is_held,
    ),
    ("fs_setattr_rule_table", setattr_rule_table),
    (
        "fs_setattr_through_vfs_and_cache",
        setattr_through_vfs_and_cache,
    ),
    ("fs_ramfs_timestamps", ramfs_timestamps),
    ("fs_fat_lfn_names_assemble", fat_lfn_names_assemble),
    (
        "fs_fat_lfn_inconsistent_runs_fall_back",
        fat_lfn_inconsistent_runs_fall_back,
    ),
    ("fs_fat_subdirectories_resolve", fat_subdirectories_resolve),
    (
        "fs_fat_directory_chain_corruption",
        fat_directory_chain_corruption,
    ),
    ("fs_fat_overlay_copy_up_nested", fat_overlay_copy_up_nested),
    ("fs_fat_tree_soak", fat_tree_soak),
];
