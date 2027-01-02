//! Filesystem: the VFS core, a read-only FAT12/16 volume on the boot disk, a
//! read/write ext2 driver (issue #99), and a ramfs scratch mount at `/tmp`
//! (issue #98).
//!
//! The FAT reader, ext2 (issue #99), and the in-memory ramfs all implement
//! [`vfs::Filesystem`]; [`init`] mounts the boot volume at `/` (FAT first,
//! then ext2 if the volume carries it) and ramfs at `/tmp`. The helpers below
//! are the kernel-side entry points: the native loader reads through `read`,
//! and the Linux ABI fd layer uses the `abi_*` surface. They stamp the current
//! task's credentials through [`vfs::Id`], so permission checks apply to every
//! read, not just the Linux syscalls.
//!
//! # Two mount tables
//!
//! Native tasks use the raw [`FS`] table above: the boot volume exactly as the
//! backend presents it. The Linux ABI gets its own table ([`ABI_FS`]) where `/`
//! is a copy-up [`overlay::Overlay`] over the boot volume, so
//! `open(O_CREAT)`/`mkdir`/`rename`/`unlink` succeed without writing the FAT
//! image (issue #136). The overlay's upper layer is in-memory and discarded on
//! reboot; native tasks do not see ABI writes. `/tmp` is one shared ramfs
//! mounted in both tables, so scratch files are visible to both.
//!
//! The configured layout mounts the same volumes in both tables, each with
//! its own metadata cache; every mutation helper below drops the other
//! table's cache entries for what it changed ([`coherence`]).
//!
//! # Layouts
//!
//! [`mounts`] picks between two: the legacy one below (FAT at `/`, ext2 data
//! disk at `/data`) and, when `lazyos.cfg` on the boot volume names an ext2
//! root by UUID ([`bootcfg`]), ext2 at `/` with FAT read-only at `/boot`. Each
//! mount carries [`vfs::MountFlags`] (`ro`, `noexec`, `nosuid`).
//!
//! # The data volume
//!
//! A second block device carrying ext2 is mounted read/write at `/data` in both
//! tables ([`mount_data_volume`]); it is the durable store. [`sync_all`] is the
//! shutdown hook that makes it consistent on disk.

mod abi_attr;
mod abi_link;
mod abi_rename;
mod abi_xattr;
pub mod boot_image;
pub mod bootcfg;
mod coherence;
pub mod copy;
pub mod ext2;
pub mod fallible;
pub mod fat;
pub mod flusher;
pub mod fuse;
pub mod hidden;
pub mod late;
pub(crate) mod mounts;
pub mod nodes;
pub mod openfile;
pub mod overlay;
pub mod ramfs;
mod tables;
#[cfg(lazyos_tests)]
mod test_tables;
pub mod vfs;
pub mod waits;
pub mod watch;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::block;
pub use abi_attr::{abi_setattr, abi_setattr_open, vfs_setattr};
use abi_link::abi_unlink_raw;
pub use abi_link::{
    abi_follow, abi_follow_noting, abi_link, abi_mkfifo, abi_open_fifo, abi_read_link, abi_symlink,
    abi_unlink,
};
pub use abi_rename::abi_rename;
pub(crate) use abi_rename::abi_rename_raw;
pub use abi_xattr::{abi_get_xattr, abi_list_xattrs, abi_remove_xattr, abi_set_xattr};
use coherence::{abi_changed, native_changed, Change};
#[cfg_attr(not(lazyos_tests), allow(unused_imports))] // probed by the suite
pub(crate) use mounts::{mount_data_volume, select_root};
use tables::{abi_with, try_abi_with, try_with, with, ABI_FS, FS};
pub use tables::{any_vfs_locked, vfs_locked};
#[cfg(lazyos_tests)]
pub use tables::{hold_vfs, tables_free_for_test};
#[cfg(lazyos_tests)]
pub use test_tables::*;
#[cfg(lazyos_tests)]
use vfs::Filesystem;
use vfs::{DirEntry, FsError, Id, Meta, MountFlags};

/// Probe the block layer and build the mount tables ([`mounts`] explains the
/// two layouts). Returns whether a root volume was found (the scratch ramfs
/// always mounts). Idempotent: a second call reports the first call's result
/// without remounting.
///
/// Device selection runs through the block registry (issue #100). Both readers
/// open the device they are handed and keep that handle (issue #244), so a
/// probe on one disk cannot read from another.
pub fn init() -> bool {
    let mut global = FS.lock();
    if let Some((_, mounted)) = global.as_ref() {
        return *mounted;
    }
    block::init();
    let mounts::Tables {
        native,
        abi,
        mounted,
        ..
    } = mounts::build(&block::devices());
    *ABI_FS.lock() = Some(Arc::new(abi));
    *global = Some((Arc::new(native), mounted));
    mounted
}

/// Flush every mounted filesystem to stable storage and mark clean volumes
/// clean. Called on the way to power-off/reboot; a filesystem that fails is
/// reported after the others have still been flushed.
pub fn sync_all() -> Result<(), FsError> {
    with(|vfs| vfs.sync_all()).unwrap_or(Ok(()))
}

/// Mount the filesystem on a registered block device at `point`. This is the
/// `mount <dev>` surface: every device is tried as FAT first (the shipped
/// read-only format) and then as ext2. A device carrying neither returns [`FsError::NotSupported`].
#[cfg_attr(not(lazyos_tests), allow(dead_code))] // the `mount <dev>` surface
pub fn mount_device(point: &str, device: &str) -> Result<(), FsError> {
    let device = block::device(device).ok_or(FsError::NotFound)?;
    // A FAT volume is bound to the device it was opened from, so any device
    // may carry one (issue #244); a non-FAT device fails the BPB checks.
    if let Some(volume) = fat::Fat16::open(device) {
        return with(|vfs| vfs.mount(point, Arc::new(volume), MountFlags::default()))
            .unwrap_or(Err(FsError::NotFound));
    }
    match ext2::Ext2::open_cached(device) {
        Ok(volume) => {
            mounts::reclaim_orphans(&volume, point);
            with(|vfs| vfs.mount(point, Arc::new(volume), MountFlags::default()))
                .unwrap_or(Err(FsError::NotFound))
        }
        Err(_) => Err(FsError::NotSupported),
    }
}

/// The flags of the native mount holding `path`.
pub fn mount_flags(path: &str) -> MountFlags {
    with(|vfs| vfs.mount_flags(path)).unwrap_or_default()
}

/// Read a whole file as the current task (permission-checked).
pub fn read(name: &str) -> Option<Vec<u8>> {
    let id = Id::current();
    with(|vfs| vfs.read_file(id, name).ok()).flatten()
}

/// List the root directory as `(name, is_dir, size)`. Only used by diagnostics
/// today; the Linux layer lists directories through [`abi_readdir`].
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub fn list() -> Vec<(String, bool, u32)> {
    let id = Id::current();
    let entries = match with(|vfs| vfs.readdir(id, "/")) {
        Some(Ok(entries)) => entries,
        _ => return Vec::new(),
    };
    entries
        .into_iter()
        .map(|entry| {
            let size = with(|vfs| vfs.stat(id, &entry.name).ok().map(|meta| meta.size))
                .flatten()
                .unwrap_or(0);
            (entry.name, entry.kind == vfs::FileKind::Dir, size as u32)
        })
        .collect()
}

/// Metadata through the native VFS (permission-checked; `__`-free results for
/// callers to map to errno).
pub fn vfs_stat(id: Id, path: &str) -> Result<Meta, FsError> {
    with(|vfs| vfs.stat(id, path)).unwrap_or(Err(FsError::NotFound))
}

/// Check `mask` on `path` itself through the native VFS (ancestors always
/// need search); returns the node's metadata.
pub fn vfs_check(id: Id, path: &str, mask: u8) -> Result<Meta, FsError> {
    with(|vfs| vfs.check(id, path, mask)).unwrap_or(Err(FsError::NotFound))
}

/// Read a whole file through the native VFS.
#[cfg_attr(not(lazyos_tests), allow(dead_code))] // used by tests/diagnostics
pub fn vfs_read(id: Id, path: &str) -> Result<Vec<u8>, FsError> {
    with(|vfs| vfs.read_file(id, path)).unwrap_or(Err(FsError::NotFound))
}

/// Read up to `buf.len()` bytes at `offset` through the native VFS (the
/// native `read_at` syscall); bounded by `buf`, never by the file's size.
pub fn vfs_read_at(id: Id, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
    with(|vfs| vfs.read(id, path, offset, buf)).unwrap_or(Err(FsError::NotFound))
}

/// Write at an offset through the VFS (used by tests and future writers).
pub fn vfs_write(id: Id, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
    let _names = openfile::native_names_shared(path)?;
    openfile::refuse_text_write(path)?;
    let written = with(|vfs| vfs.write(id, path, offset, data)).unwrap_or(Err(FsError::NotFound));
    if written != Ok(0) {
        native_changed(path, Change::Content, &written);
    }
    written
}

/// Create a regular file through the VFS.
pub fn vfs_create(id: Id, path: &str, mode: u16) -> Result<Meta, FsError> {
    hidden::refuse_reserved(path)?;
    let _names = openfile::native_names_shared(path)?;
    let created = with(|vfs| vfs.create(id, path, mode)).unwrap_or(Err(FsError::NotFound));
    native_changed(path, Change::Name, &created);
    watch::made(path, false, &created);
    created
}

/// Create a directory through the VFS.
pub fn vfs_mkdir(id: Id, path: &str, mode: u16) -> Result<Meta, FsError> {
    hidden::refuse_reserved(path)?;
    let _names = openfile::native_names_shared(path)?;
    let made = with(|vfs| vfs.mkdir(id, path, mode)).unwrap_or(Err(FsError::NotFound));
    native_changed(path, Change::Name, &made);
    watch::made(path, true, &made);
    made
}

/// Truncate or extend a regular file through the VFS.
pub fn vfs_truncate(id: Id, path: &str, size: u64) -> Result<(), FsError> {
    let _names = openfile::native_names_shared(path)?;
    openfile::refuse_text_write(path)?;
    let truncated = with(|vfs| vfs.truncate(id, path, size)).unwrap_or(Err(FsError::NotFound));
    native_changed(path, Change::Content, &truncated);
    truncated
}

/// List a directory through the native VFS (permission-checked).
pub fn vfs_readdir(id: Id, path: &str) -> Result<Vec<DirEntry>, FsError> {
    with(|vfs| vfs.readdir(id, path)).unwrap_or(Err(FsError::NotFound))
}

/// Remove an empty directory through the native VFS.
pub fn vfs_rmdir(id: Id, path: &str) -> Result<(), FsError> {
    let _names = openfile::native_names_lock(path)?;
    let removed = with(|vfs| vfs.rmdir(id, path)).unwrap_or(Err(FsError::NotFound));
    let removed = openfile::rmdir_parked(id, path, removed);
    native_changed(path, Change::Name, &removed);
    watch::gone(path, true, &removed);
    removed
}

/// Remove a regular file through the VFS.
pub fn vfs_unlink(id: Id, path: &str) -> Result<(), FsError> {
    let _names = openfile::native_names_lock(path)?;
    // A running program keeps its data under a hidden name (`openfile::image`).
    if openfile::unlink_text(id, path)? {
        return Ok(());
    }
    let unlinked = with(|vfs| vfs.unlink(id, path)).unwrap_or(Err(FsError::NotFound));
    if unlinked.is_ok() {
        openfile::forget_name(path);
    }
    native_changed(path, Change::Name, &unlinked);
    watch::gone(path, false, &unlinked);
    unlinked
}

/// Rename within one mount through the VFS.
pub fn vfs_rename(id: Id, from: &str, to: &str) -> Result<(), FsError> {
    hidden::refuse_reserved(to)?;
    let _names = openfile::native_names_lock(to)?;
    nodes::same_instance(nodes::native_fs_arc(from), nodes::native_fs_arc(to))?;
    let moving = watch::moving(from, to);
    let displaced = openfile::displace_text(id, from, to)?;
    let renamed = with(|vfs| vfs.rename(id, from, to)).unwrap_or(Err(FsError::NotFound));
    // Open files and watches take the new name one after the other, so that
    // what is done with a file meanwhile is told under one of them.
    displaced.finish(from, to, &renamed);
    if let Some(moving) = moving.filter(|_| renamed.is_ok()) {
        moving.follow();
        moving.tell();
    }
    native_changed(from, Change::Name, &renamed);
    native_changed(to, Change::Name, &renamed);
    renamed
}

/// Make `path` durable (`fsync(2)`) after the table's lock is released (see
/// [`abi_flush`]): a regular file on its own where its backend can, as the
/// Linux `fsync`; a directory flushes its whole filesystem. A later ext2
/// rename puts its new name on the disk at its own barrier, after the blocks
/// this wrote, so write-temp, fsync, rename stays ordered.
pub fn vfs_flush(id: Id, path: &str) -> Result<(), FsError> {
    with(|vfs| vfs.flush_target(id, path, false))
        .unwrap_or(Err(FsError::NotFound))?
        .run()
}

/// The global creation mask.
#[cfg_attr(not(lazyos_tests), allow(dead_code))] // read back by tests/diagnostics
pub fn vfs_umask() -> u16 {
    with(|vfs| vfs.umask()).unwrap_or(0)
}

/// Set the global creation mask, returning the previous one (`umask(2)`).
#[cfg_attr(not(lazyos_tests), allow(dead_code))] // used by tests/diagnostics
pub fn vfs_set_umask(mask: u16) -> u16 {
    with(|vfs| vfs.set_umask(mask)).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Linux ABI surface (issue #136)
//
// These mirror the native helpers above against the ABI mount table, where the
// root is a copy-up overlay (see the module docs). The Linux syscall layer is
// the only caller.
// ---------------------------------------------------------------------------

/// Mount points of the Linux ABI table, in mount order, with each
/// filesystem's short name (which ends in `(ro)` for a read-only mount).
pub fn abi_mounts() -> Vec<(String, &'static str)> {
    abi_with(|vfs| vfs.mounts()).unwrap_or_default()
}

/// The flags of the Linux ABI mount holding `path`.
pub fn abi_mount_flags(path: &str) -> MountFlags {
    abi_with(|vfs| vfs.mount_flags(path)).unwrap_or_default()
}

/// Metadata through the Linux ABI VFS (permission-checked).
pub fn abi_stat(id: Id, path: &str) -> Result<Meta, FsError> {
    abi_with(|vfs| vfs.stat(id, path)).unwrap_or(Err(FsError::NotFound))
}

/// Access check on one Linux ABI path.
pub fn abi_check(id: Id, path: &str, mask: u8) -> Result<Meta, FsError> {
    abi_with(|vfs| vfs.check(id, path, mask)).unwrap_or(Err(FsError::NotFound))
}

/// Read a whole file through the Linux ABI VFS.
pub fn abi_read(id: Id, path: &str) -> Result<Vec<u8>, FsError> {
    abi_with(|vfs| vfs.read_file(id, path)).unwrap_or(Err(FsError::NotFound))
}

/// List a directory through the Linux ABI VFS.
pub fn abi_readdir(id: Id, path: &str) -> Result<Vec<DirEntry>, FsError> {
    abi_with(|vfs| vfs.readdir(id, path)).unwrap_or(Err(FsError::NotFound))
}

/// Write at an offset through the Linux ABI VFS.
pub fn abi_write(id: Id, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
    let _names = openfile::names_shared(path)?;
    openfile::refuse_text_write(path)?;
    let written =
        abi_with(|vfs| vfs.write(id, path, offset, data)).unwrap_or(Err(FsError::NotFound));
    if written != Ok(0) {
        abi_changed(path, Change::Content, &written);
    }
    written
}

/// Truncate a file through the Linux ABI VFS (`O_TRUNC`).
pub fn abi_truncate(id: Id, path: &str, size: u64) -> Result<(), FsError> {
    let _names = openfile::names_shared(path)?;
    openfile::refuse_text_write(path)?;
    let truncated = abi_with(|vfs| vfs.truncate(id, path, size)).unwrap_or(Err(FsError::NotFound));
    abi_changed(path, Change::Content, &truncated);
    truncated
}

/// Create a regular file through the Linux ABI VFS.
#[cfg_attr(not(lazyos_tests), allow(dead_code))] // `open(2)` asks which file it made
pub fn abi_create(id: Id, path: &str, mode: u16) -> Result<Meta, FsError> {
    hidden::refuse_reserved(path)?;
    let _names = openfile::names_shared(path)?;
    let created = abi_with(|vfs| vfs.create(id, path, mode)).unwrap_or(Err(FsError::NotFound));
    abi_changed(path, Change::Name, &created);
    watch::made(path, false, &created);
    created
}

/// [`abi_create`], also saying which file it made (an `O_CREAT` open; the
/// node lookup that takes is a round trip on FUSE, so only it asks).
pub fn abi_create_identified(
    id: Id,
    path: &str,
    mode: u16,
) -> Result<(Meta, vfs::Created), FsError> {
    hidden::refuse_reserved(path)?;
    let _names = openfile::names_shared(path)?;
    let created =
        abi_with(|vfs| vfs.create_identified(id, path, mode)).unwrap_or(Err(FsError::NotFound));
    let changed = created.as_ref().map(|(meta, _)| *meta).map_err(|e| *e);
    abi_changed(path, Change::Name, &changed);
    watch::made(path, false, &changed);
    created
}

/// Create a directory through the Linux ABI VFS.
pub fn abi_mkdir(id: Id, path: &str, mode: u16) -> Result<Meta, FsError> {
    hidden::refuse_reserved(path)?;
    let _names = openfile::names_shared(path)?;
    let made = abi_with(|vfs| vfs.mkdir(id, path, mode)).unwrap_or(Err(FsError::NotFound));
    abi_changed(path, Change::Name, &made);
    watch::made(path, true, &made);
    made
}

/// Read up to `buf.len()` bytes at `offset` through the Linux ABI VFS.
pub fn abi_read_at(id: Id, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
    abi_with(|vfs| vfs.read(id, path, offset, buf)).unwrap_or(Err(FsError::NotFound))
}

/// Flush the filesystem holding `path` (`fsync`/`fdatasync`/`syncfs`).
///
/// The table's lock is released before the device is written: a flush takes
/// as long as the dirty data it writes, and every other task's file call
/// waits on that lock meanwhile. `whole` flushes the filesystem (`syncfs`);
/// otherwise the one file, as far as its backend can (`fsync`).
pub fn abi_flush(id: Id, path: &str, whole: bool) -> Result<(), FsError> {
    abi_with(|vfs| vfs.flush_target(id, path, whole))
        .unwrap_or(Err(FsError::NotFound))?
        .run()
}

/// Flush every mount of the Linux ABI table (`sync`). The `/tmp` ramfs is the
/// same instance in both tables and the overlay has nothing to flush, so this
/// is the durability of the data volume; one failing mount does not stop the
/// others. Hidden names of closed unlinked files a removal had to leave are
/// tried again first.
pub fn abi_sync_all() -> Result<(), FsError> {
    openfile::reap_pending();
    // The mounts are flushed after the table's lock is released, as in
    // [`abi_flush`].
    match abi_with(|vfs| vfs.filesystems()) {
        Some(filesystems) => vfs::flush_all(filesystems),
        None => Ok(()),
    }
}

/// Capacity of the filesystem holding `path` in the native table (the one
/// the native syscalls resolve paths in).
pub fn vfs_statfs(id: Id, path: &str) -> Result<vfs::StatFs, FsError> {
    with(|vfs| vfs.statfs(id, path)).unwrap_or(Err(FsError::NotFound))
}

/// Capacity of the filesystem holding `path` (`statfs`).
pub fn abi_statfs(id: Id, path: &str) -> Result<vfs::StatFs, FsError> {
    abi_with(|vfs| vfs.statfs(id, path)).unwrap_or(Err(FsError::NotFound))
}

/// Whether `path` lives on an ext2 volume (the data volume, or an ext2 root and
/// home) or a user-space filesystem ([`fuse`]), whose files a Linux descriptor
/// reads and writes in place ([`openfile::OpenFile`]) instead of through a
/// snapshot: a snapshot would copy a whole remote file into the kernel heap
/// at `open`. False when `path` is on the copy-up root or a ramfs.
pub fn abi_persistent(path: &str) -> bool {
    abi_with(|vfs| vfs.mount_fs_name(path))
        .flatten()
        .is_some_and(|name| name.starts_with("ext2") || name == "fuse")
}

/// Whether a Linux open of the file at `path` reads it through, by path or
/// node, rather than copying it whole into the heap (issue #265): true on
/// every mount (the copy-up root and the ramfs included, not just
/// [`abi_persistent`] volumes). Only fabricated entries, which no mount
/// backs, are still snapshotted.
pub fn abi_read_through(path: &str) -> bool {
    abi_with(|vfs| vfs.mount_fs_name(path)).flatten().is_some()
}

/// Remove an empty directory through the Linux ABI VFS. Files unlinked while
/// open and still parked in it do not count ([`openfile::rmdir`], #612).
pub fn abi_rmdir(id: Id, path: &str) -> Result<(), FsError> {
    let _names = openfile::names_lock(path)?;
    let removed = openfile::rmdir(id, path);
    abi_changed(path, Change::Name, &removed);
    watch::gone(path, true, &removed);
    removed
}

/// The creation mask of the Linux ABI table.
pub fn abi_umask() -> u16 {
    abi_with(|vfs| vfs.umask()).unwrap_or(0o022)
}

/// Set the ABI creation mask, returning the previous one (`umask(2)`).
pub fn abi_set_umask(mask: u16) -> u16 {
    abi_with(|vfs| vfs.set_umask(mask)).unwrap_or(0)
}
