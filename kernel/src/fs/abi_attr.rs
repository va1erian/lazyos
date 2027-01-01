//! Attribute changes (`chmod`, `chown`, `utimensat`) through the Linux ABI
//! mount table, and the native `chmod` (syscall 32) through the native one.
//! Kept beside, not inside, the other `abi_*`/`vfs_*` helpers in `mod.rs` to
//! hold that file under the size limit.
//!
//! Each holds the names until the file's watchers are told, by its name.

use super::coherence::{abi_changed, abi_changed_quietly, native_changed, Change};
use super::vfs::{AttrRequest, FsError, Id, Meta};
use super::{abi_with, openfile, with};

/// Change an attribute of `path` as `id` (search needed on every ancestor).
pub fn abi_setattr(id: Id, path: &str, request: AttrRequest) -> Result<Meta, FsError> {
    let _names = openfile::names_shared(path)?;
    let changed = abi_with(|vfs| vfs.setattr(id, path, request)).unwrap_or(Err(FsError::NotFound));
    if !request.is_empty() {
        abi_changed(path, Change::Attributes, &changed);
    }
    changed
}

/// Change an attribute of a file `id` holds open at `path` (`fchmod`,
/// `fchown`, `futimens`): the name is not searched again, only the request's
/// ownership rule applies. The caller tells the watchers, as whoever has the
/// file open ([`openfile::OpenFile::tell`]).
pub fn abi_setattr_open(id: Id, path: &str, request: AttrRequest) -> Result<Meta, FsError> {
    let _names = openfile::names_shared(path)?;
    let changed =
        abi_with(|vfs| vfs.setattr_open(id, path, request)).unwrap_or(Err(FsError::NotFound));
    abi_changed_quietly(path, Change::Attributes, &changed);
    changed
}

/// Change an attribute of `path` as `id` through the native mount table: the
/// same [`Vfs::setattr`](super::vfs::Vfs::setattr) rules the Linux `chmod`
/// family gets (owner or root, read-only mounts refused first).
pub fn vfs_setattr(id: Id, path: &str, request: AttrRequest) -> Result<Meta, FsError> {
    let _names = openfile::native_names_shared(path)?;
    let changed = with(|vfs| vfs.setattr(id, path, request)).unwrap_or(Err(FsError::NotFound));
    if !request.is_empty() {
        native_changed(path, Change::Attributes, &changed);
    }
    changed
}
