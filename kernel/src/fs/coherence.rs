//! Keeping the two mount tables' metadata caches coherent.
//!
//! In the configured layout the native and Linux ABI tables mount the same
//! volume instances, but each [`Vfs`] keeps its own dentry and inode cache. A
//! mutation through one table must drop what the other cached for the same
//! path, or the other side answers stale metadata: a native `chmod` that
//! tightens a file would still let a Linux `access`/`open` through, and an
//! ABI `rmdir` would leave the native table stat-ing a directory that is gone.
//!
//! Each helper here runs after the mutation, with the mutating table's lock
//! already released, so the two locks are never held together. In the legacy
//! layout the ABI root is an overlay over a different filesystem; dropping
//! cache entries that did not change there costs one re-read and nothing else.

use super::vfs::{FsError, Path, Vfs};
use super::{abi_with, with};

/// What a mutation changed about its path.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Change {
    /// Contents (`write`, `truncate`): the name still refers to the same inode.
    Content,
    /// Attributes (`chmod`, `chown`, `utimens`, the link count): likewise.
    Attributes,
    /// The name itself (`create`, `mkdir`, `rmdir`, `unlink`, either side of
    /// a `rename`): it may now name another inode or none, and its parent's
    /// size, link count and times moved too.
    Name,
}

/// A native mutation of `path` ended with `result`: drop the Linux ABI
/// table's cache for it (`accountsd`'s `/system/etc/passwd` view, U1, is
/// rewritten natively and read by Linux programs), unless it was refused
/// before it changed anything.
pub(super) fn native_changed<T>(path: &str, change: Change, result: &Result<T, FsError>) {
    if may_have_changed(result) {
        if change != Change::Name {
            // Pages of a file-backed mapping follow a native write.
            super::openfile::content_changed(path, true);
        }
        abi_with(|vfs| apply(vfs, path, change));
        tell(path, change, result.is_ok());
    }
}

/// A Linux ABI mutation of `path` ended with `result`: drop the native
/// table's cache for it, unless it was refused before it changed anything.
pub(super) fn abi_changed<T>(path: &str, change: Change, result: &Result<T, FsError>) {
    abi_changed_quietly(path, change, result);
    if may_have_changed(result) {
        tell(path, change, result.is_ok());
    }
}

/// [`abi_changed`] of a file that is open, whose [`OpenFile`] tells its
/// watchers itself.
///
/// [`OpenFile`]: super::openfile::OpenFile
pub(super) fn abi_changed_quietly<T>(path: &str, change: Change, result: &Result<T, FsError>) {
    if may_have_changed(result) {
        if change != Change::Name {
            // Pages of a file-backed mapping follow a truncation by name.
            super::openfile::content_changed(path, false);
        }
        with(|vfs| apply(vfs, path, change));
    }
}

/// Tell the file's watchers. What a change of name was, only its maker knows.
fn tell(path: &str, change: Change, done: bool) {
    match change {
        Change::Content if done => super::watch::modified(path),
        Change::Attributes if done => super::watch::attributes(path),
        _ => {}
    }
}

/// Whether a mutation that ended with `result` may have changed the volume.
/// The refusals below are decided before anything is written (a lookup, a
/// permission or a shape check), so a repeated failing `rmdir` of a full
/// directory does not drop the other table's cache of everything below it;
/// anything else (success, `NoSpace` or `Io` partway, an unexpected error)
/// is treated as a change.
pub(super) fn may_have_changed<T>(result: &Result<T, FsError>) -> bool {
    !matches!(
        result,
        Err(FsError::NotFound
            | FsError::Exists
            | FsError::NotDir
            | FsError::IsDir
            | FsError::NotEmpty
            | FsError::Access
            | FsError::NotPermitted
            | FsError::ReadOnly
            | FsError::NameTooLong
            | FsError::CrossDevice
            | FsError::Loop
            | FsError::NoAttribute)
    )
}

fn apply(vfs: &Vfs, path: &str, change: Change) {
    match change {
        Change::Content | Change::Attributes => vfs.forget(path),
        Change::Name => {
            vfs.invalidate(path);
            let parsed = Path::parse(path);
            if !parsed.is_root() {
                vfs.forget(&parsed.parent().to_path_string());
            }
        }
    }
}
