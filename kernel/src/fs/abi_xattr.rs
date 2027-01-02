//! Extended attributes through the Linux ABI mount table, for the Linux calls
//! and the Messenger file service alike; `vfs/xattr.rs` has the rules. A change
//! holds the names until the file's watchers are told, like the other
//! attribute changes (`abi_attr.rs`).

use alloc::string::String;
use alloc::vec::Vec;

use super::coherence::{abi_changed, abi_changed_quietly, Change};
use super::vfs::{FsError, Id, Reach, XattrMode};
use super::{abi_with, openfile};

/// The value of the attribute `name` of `path`.
pub fn abi_get_xattr(id: Id, path: &str, reach: Reach, name: &str) -> Result<Vec<u8>, FsError> {
    abi_with(|vfs| vfs.get_xattr(id, path, reach, name)).unwrap_or(Err(FsError::NotFound))
}

/// The names of the attributes of `path` that `id` may know of.
pub fn abi_list_xattrs(id: Id, path: &str, reach: Reach) -> Result<Vec<String>, FsError> {
    abi_with(|vfs| vfs.list_xattrs(id, path, reach)).unwrap_or(Err(FsError::NotFound))
}

/// Give `path` the attribute `name`.
pub fn abi_set_xattr(
    id: Id,
    path: &str,
    reach: Reach,
    name: &str,
    value: &[u8],
    mode: XattrMode,
) -> Result<(), FsError> {
    let _names = openfile::names_shared(path)?;
    let set = abi_with(|vfs| vfs.set_xattr(id, path, reach, name, value, mode));
    changed(path, reach, set.unwrap_or(Err(FsError::NotFound)))
}

/// Take the attribute `name` from `path`.
pub fn abi_remove_xattr(id: Id, path: &str, reach: Reach, name: &str) -> Result<(), FsError> {
    let _names = openfile::names_shared(path)?;
    let removed = abi_with(|vfs| vfs.remove_xattr(id, path, reach, name));
    changed(path, reach, removed.unwrap_or(Err(FsError::NotFound)))
}

/// Drop what the native table knew of `path` and tell its watchers. Whoever
/// has it open tells them itself, by the name it was opened under
/// ([`openfile::OpenFile::tell`]).
fn changed(path: &str, reach: Reach, result: Result<(), FsError>) -> Result<(), FsError> {
    match reach {
        Reach::Name => abi_changed(path, Change::Attributes, &result),
        Reach::Open => abi_changed_quietly(path, Change::Attributes, &result),
    }
    result
}
