//! The two global mount tables and the helpers that reach them.
//!
//! Each global is only a pointer to its [`Vfs`]: a caller takes the lock
//! long enough to clone the `Arc` and works on the table after letting go.
//! The table's own lock is never held across a call into a filesystem that
//! opted in (`vfs/table.rs`), so neither these locks nor the tables' are
//! what a slow volume makes everybody wait for any more.

use alloc::sync::Arc;

use super::vfs::{self, Vfs};
use crate::task::relax::YieldMutex;

/// The native kernel VFS and whether the boot volume mounted. `None` until
/// [`super::init`] runs.
pub(super) static FS: YieldMutex<Option<(Arc<Vfs>, bool)>> = YieldMutex::named("vfs", None);

/// The Linux ABI's mount table: a copy-up overlay over the boot volume at `/`
/// (or a plain ramfs when no volume mounted) plus a ramfs at `/tmp`. Built by
/// [`super::init`]; `None` until the boot volumes are mounted.
pub(super) static ABI_FS: YieldMutex<Option<Arc<Vfs>>> = YieldMutex::named("abi-vfs", None);

fn native() -> Option<Arc<Vfs>> {
    FS.lock().as_ref().map(|(vfs, _)| Arc::clone(vfs))
}

fn abi() -> Option<Arc<Vfs>> {
    ABI_FS.lock().clone()
}

/// Run `f` against the global VFS, if it is mounted.
pub(super) fn with<T>(f: impl FnOnce(&Vfs) -> T) -> Option<T> {
    native().map(|vfs| f(&vfs))
}

/// [`with`], unless another task holds the table's pointer right now
/// (`None` then too): for background work that must never wait on a
/// foreground operation. What `f` asks of the table must not wait either
/// (`Vfs::try_filesystems`, `Vfs::try_unmount`).
pub(super) fn try_with<T>(f: impl FnOnce(&Vfs) -> T) -> Option<T> {
    let vfs = FS.try_lock()?.as_ref().map(|(vfs, _)| Arc::clone(vfs))?;
    Some(f(&vfs))
}

/// Run `f` against the Linux ABI's VFS, if [`super::init`] has built it.
pub(super) fn abi_with<T>(f: impl FnOnce(&Vfs) -> T) -> Option<T> {
    abi().map(|vfs| f(&vfs))
}

/// [`abi_with`], unless another task holds the table's pointer right now.
pub(super) fn try_abi_with<T>(f: impl FnOnce(&Vfs) -> T) -> Option<T> {
    let vfs = ABI_FS.try_lock()?.clone()?;
    Some(f(&vfs))
}

/// Whether a task is inside the native VFS right now (the NMI hang report):
/// its pointer or any table held, or a filesystem call in flight.
pub fn vfs_locked() -> bool {
    FS.is_locked() || vfs::calls_in_flight() > 0
}

/// Whether a task is inside either mount table right now, waiting in a
/// filesystem call made through it or holding it. A block provider's native
/// fs call is refused then (`process::fsops`, issue #704): the task inside
/// may be waiting for that very provider.
pub fn any_vfs_locked() -> bool {
    FS.is_locked() || ABI_FS.is_locked() || vfs::calls_in_flight() > 0
}

/// Whether neither table is held right now (the FUSE suite's daemon checks
/// it is served with the tables free).
#[cfg(lazyos_tests)]
pub fn tables_free_for_test() -> bool {
    let free = |vfs: Option<Arc<Vfs>>| vfs.is_none_or(|vfs| !vfs.table_locked_for_test());
    free(native()) && free(abi())
}

/// Run `f` with the native VFS (or, `abi`, the Linux ABI table) held and a
/// call in flight, as a task waiting for a block provider is (the provider
/// tests).
#[cfg(lazyos_tests)]
pub fn hold_vfs<T>(abi_table: bool, f: impl FnOnce() -> T) -> T {
    let table = if abi_table { abi() } else { native() };
    match table {
        Some(vfs) => vfs.hold(f),
        None => Vfs::new().hold(f),
    }
}
