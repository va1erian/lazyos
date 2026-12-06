//! `open(O_CREAT)` of a new file is the creator's whatever its mode, so the
//! open after the create checks nothing for that file. Create and open are
//! two steps: a second thread of the creator can rename another user's
//! `0600` file over the new name in between (a writable directory that is
//! not sticky). The open must then check the file it finds, by the node it
//! opened, and refuse; skipping the check for any file at the name hands the
//! other user's file over for reading and writing.
//!
//! Run in one task, in the order the race takes: create, rename, open (as
//! `process/linux/path.rs` opens after `O_CREAT`), on a filesystem called
//! with the table released and on one called under it.

use super::*;
use crate::fs::openfile::OpenFile;

static CREATED: Stall = Stall::new();

const OWNER: Id = Id::new(1000, 1000);

fn case(unlocked: bool) -> Result<(), String> {
    CREATED.reset();
    let fs = Arc::new(StallFs::new(&CREATED, unlocked));
    fs.inner.mkdir("d", 0o777, ROOT).map_err(err)?;
    fs.inner
        .create("d/secret", 0o600, Id::new(2000, 2000))
        .map_err(err)?;
    fs.inner.write("d/secret", 0, b"secret").map_err(err)?;
    let shared = table_with(Arc::clone(&fs) as Arc<dyn Filesystem>)?;
    let Ok(abi) = Arc::try_unwrap(shared) else {
        return Err(String::from("the table is shared"));
    };
    let previous = crate::fs::install_abi_for_test(abi);
    let result = race();
    crate::fs::restore_abi_for_test(previous);
    CREATED.reset();
    result
}

fn race() -> Result<(), String> {
    let both = vfs::READ | vfs::WRITE;
    // Its own new file, mode 0o200, opens for reading and writing.
    let mine = crate::fs::abi_create(OWNER, "/slow/d/own", 0o200).map_err(err)?;
    let own = OpenFile::open_as(
        OWNER,
        both,
        Some(mine.ino),
        "/slow/d/own",
        true,
        true,
        false,
    );
    check!(own.is_ok(), "the creator's own 0o200 file: {:?}", own.err());
    drop(own);
    // Created, then replaced by the other user's file before the open.
    let made = crate::fs::abi_create(OWNER, "/slow/d/x", 0o644).map_err(err)?;
    crate::fs::abi_rename(OWNER, "/slow/d/secret", "/slow/d/x").map_err(err)?;
    let opened = OpenFile::open_as(OWNER, both, Some(made.ino), "/slow/d/x", true, true, false);
    let read = opened.as_ref().ok().map(|file| {
        let mut buf = [0u8; 8];
        file.read_at(0, &mut buf).map(|n| buf[..n].to_vec())
    });
    check!(
        opened.is_err(),
        "the open after the create handed over another user's file: {read:?}"
    );
    check!(
        opened.as_ref().err() == Some(&FsError::Access),
        "open after the swap: {:?}",
        opened.err()
    );
    Ok(())
}

/// On a filesystem called with the table released (FUSE).
pub fn created_then_swapped_unlocked() -> Result<(), String> {
    case(true)
}

/// On a filesystem called with the table held (ext2 today).
pub fn created_then_swapped_locked() -> Result<(), String> {
    case(false)
}
