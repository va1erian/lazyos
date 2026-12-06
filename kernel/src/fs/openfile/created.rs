//! The check an `O_CREAT` open makes of the file it finds at its name.

use crate::fs::vfs::{FsError, Id, Node};

/// After `O_CREAT` made inode `created` at `path`: the file opened there is
/// checked for `mask` like any other unless it is that inode. Between the
/// create and the open, a rename may have put another file at the name (a
/// writable shared directory); its own mode then decides, by the node
/// opened, not by the name.
pub(super) fn check_unless_created(
    node: Option<&Node>,
    path: &str,
    id: Id,
    mask: u8,
    created: u64,
) -> Result<(), FsError> {
    let meta = match node {
        Some(node) => node.stat()?,
        None => crate::fs::abi_stat(Id::ROOT, path)?,
    };
    if meta.ino == created {
        return Ok(());
    }
    crate::fs::vfs::check_access(&meta, id, mask)
}
