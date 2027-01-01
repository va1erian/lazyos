//! Names through the Linux ABI mount table: hard links (issue #871), symbolic
//! links, FIFOs and `unlink`, kept beside the other `abi_*` helpers in `mod.rs` to hold that
//! file under the size limit.

use alloc::string::String;

use super::coherence::{abi_changed, Change};
use super::vfs::{FifoNode, Followed, FsError, Id, Last, Meta};
use super::{abi_with, hidden, openfile, watch};

/// `link(existing, new)` as `id` ([`Vfs::link`](super::vfs::Vfs::link) has
/// the rules). The reserved namespace stays the kernel's: no new name may be
/// made in it (`EINVAL`, as for `create`), and a file parked there is one
/// that was unlinked while open, which a new name must not bring back
/// (`ENOENT`, what Linux answers for a file with no name left).
pub fn abi_link(id: Id, existing: &str, new: &str) -> Result<(), FsError> {
    hidden::refuse_reserved(new)?;
    if hidden::refuse_reserved(existing).is_err() {
        return Err(FsError::NotFound);
    }
    // A name is added while no open file's names are being decided on. The
    // lock is the new name's filesystem's, the one `Vfs::link` holds (a link
    // across mounts is refused there, after its own checks: a name that
    // exists is `EEXIST` first, as on Linux; it takes no other instance's
    // names, so it needs no `EXDEV` up front as a rename does).
    let _names = openfile::names_lock(new)?;
    let linked = abi_with(|vfs| vfs.link(id, existing, new)).unwrap_or(Err(FsError::NotFound));
    // The new name now names the file; the old one's inode changed (its link
    // count and change time), which the native table must not answer stale.
    abi_changed(new, Change::Name, &linked);
    abi_changed(existing, Change::Attributes, &linked);
    watch::made(new, false, &linked);
    linked
}

/// `symlink(target, path)` as `id` ([`Vfs::symlink`](super::vfs::Vfs::symlink)).
/// The reserved namespace stays the kernel's, as for `create`.
pub fn abi_symlink(id: Id, target: &str, path: &str) -> Result<Meta, FsError> {
    hidden::refuse_reserved(path)?;
    let _names = openfile::names_shared(path)?;
    let made = abi_with(|vfs| vfs.symlink(id, target, path)).unwrap_or(Err(FsError::NotFound));
    abi_changed(path, Change::Name, &made);
    watch::made(path, false, &made);
    made
}

/// Make a FIFO at `path` (`mkfifo`).
pub fn abi_mkfifo(id: Id, path: &str, mode: u16) -> Result<Meta, FsError> {
    hidden::refuse_reserved(path)?;
    let _names = openfile::names_shared(path)?;
    let made = abi_with(|vfs| vfs.mkfifo(id, path, mode)).unwrap_or(Err(FsError::NotFound));
    abi_changed(path, Change::Name, &made);
    watch::made(path, false, &made);
    made
}

/// Open the FIFO at `path` ([`Vfs::open_fifo`](super::vfs::Vfs::open_fifo)).
pub fn abi_open_fifo(
    id: Id,
    path: &str,
    mask: u8,
    may_create: bool,
) -> Result<(FifoNode, Meta), FsError> {
    abi_with(|vfs| vfs.open_fifo(id, path, mask, may_create)).unwrap_or(Err(FsError::NotFound))
}

/// The target of the symbolic link at `path` (`readlink`).
pub fn abi_read_link(id: Id, path: &str) -> Result<String, FsError> {
    abi_with(|vfs| vfs.read_link(id, path)).unwrap_or(Err(FsError::NotFound))
}

/// The link-free path `raw` names from the link-free `base`
/// ([`Vfs::follow`](super::vfs::Vfs::follow)): the only way a link is ever
/// followed, for the Linux path calls alone.
pub fn abi_follow(id: Id, base: &str, raw: &str, last: Last) -> Result<String, FsError> {
    abi_with(|vfs| vfs.follow(id, base, raw, last)).unwrap_or(Err(FsError::NotFound))
}

/// [`abi_follow`], with what was learned on the way
/// ([`Vfs::follow_noting`](super::vfs::Vfs::follow_noting)).
pub fn abi_follow_noting(id: Id, base: &str, raw: &str, last: Last) -> Result<Followed, FsError> {
    abi_with(|vfs| vfs.follow_noting(id, base, raw, last)).unwrap_or(Err(FsError::NotFound))
}

/// Remove a regular file or a symbolic link through the Linux ABI VFS. A file that a descriptor
/// still has open loses its name but keeps its data until the last close
/// ([`openfile`]).
pub fn abi_unlink(id: Id, path: &str) -> Result<(), FsError> {
    let _names = openfile::names_lock(path)?;
    if openfile::unlink_open(id, path)? {
        return Ok(());
    }
    abi_unlink_raw(id, path)
}

/// Delete a name outright, with no regard for open descriptors (the hidden
/// entry of an unlinked file is deleted this way when its last one closes).
pub(super) fn abi_unlink_raw(id: Id, path: &str) -> Result<(), FsError> {
    let unlinked = abi_with(|vfs| vfs.unlink(id, path)).unwrap_or(Err(FsError::NotFound));
    abi_changed(path, Change::Name, &unlinked);
    watch::gone(path, false, &unlinked);
    unlinked
}
