//! Renames through the Linux ABI mount table (kept beside, not inside, the
//! other `abi_*` helpers in `mod.rs` to hold that file under the size limit).

use super::coherence::{abi_changed, Change};
use super::vfs::{FsError, Id};
use super::{abi_with, hidden, nodes, openfile, watch};

/// Rename within one mount through the Linux ABI VFS. Open files follow their
/// name, and one that the rename replaces is unlinked, not destroyed
/// ([`openfile`]).
pub fn abi_rename(id: Id, from: &str, to: &str) -> Result<(), FsError> {
    hidden::refuse_reserved(to)?;
    let _names = openfile::names_lock(to)?;
    // Under the lock, so the answer is about the instance held; a mount
    // change landing after it makes `displace`'s look at `from` fail with
    // `Io` instead (a second instance's names are never waited for).
    nodes::same_instance(nodes::abi_fs_arc(from), nodes::abi_fs_arc(to))?;
    // Two spellings of one name (`/tmp/a` and `/transient/a`), or two hard
    // links of one file, are no replacement: `displace` tells, by the file,
    // and no open file follows a rename that moved nothing.
    let moving = watch::moving(from, to);
    let displaced = openfile::displace(id, from, to)?;
    let moved = !displaced.as_ref().is_some_and(|d| d.same_file());
    let renamed = rename(id, from, to);
    if let Some(displaced) = displaced {
        displaced.settle(renamed.is_ok());
    }
    if renamed.is_ok() && moved {
        // One after the other, with nothing between that may wait: what is
        // done with the file meanwhile is told under one of its names.
        openfile::retarget(from, to);
        if let Some(moving) = moving {
            moving.follow();
            moving.tell();
        }
    }
    renamed
}

/// Rename a name with no regard for open descriptors. Watches follow it, but
/// nobody is told: the caller knows whether it is anybody's business.
pub(crate) fn abi_rename_raw(id: Id, from: &str, to: &str) -> Result<(), FsError> {
    let moving = watch::moving(from, to);
    let renamed = rename(id, from, to);
    if let Some(moving) = moving.filter(|_| renamed.is_ok()) {
        moving.follow();
    }
    renamed
}

fn rename(id: Id, from: &str, to: &str) -> Result<(), FsError> {
    let renamed = abi_with(|vfs| vfs.rename(id, from, to)).unwrap_or(Err(FsError::NotFound));
    abi_changed(from, Change::Name, &renamed);
    abi_changed(to, Change::Name, &renamed);
    renamed
}
