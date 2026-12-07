//! The upper layer's append slack (`ramfs::slack`) never counts against the
//! overlay's byte cap: only the files' lengths do.

use super::*;

const CAP: usize = 64 * 1024;
const PIECE: usize = 512;

/// A file appended in small writes holds slack in the upper ramfs (up to the
/// cap); writes and creates the files' lengths allow still succeed, the cap
/// on the lengths still holds, and `usage` reports the lengths.
pub fn append_slack_not_counted() -> Result<(), String> {
    let lower = lower_fixture()?;
    let overlay = Arc::new(Overlay::with_limits(lower, CAP, 16));
    let vfs = Vfs::new();
    vfs.mount("/", overlay.clone(), crate::fs::vfs::MountFlags::default())
        .map_err(fs_error)?;
    let root = Id::ROOT;
    let piece = [0x5Au8; PIECE];

    vfs.create(root, "/LOG.TXT", 0o644).map_err(fs_error)?;
    let log = 40 * 1024;
    for offset in (0..log).step_by(PIECE) {
        vfs.write(root, "/LOG.TXT", offset as u64, &piece)
            .map_err(fs_error)?;
    }
    check!(
        overlay.usage().0 == log,
        "usage is not the lengths: {:?}",
        overlay.usage()
    );
    // 40 KiB stored, 24 KiB left: a 20 KiB file fits, whatever slack the
    // log's growth reserved.
    vfs.create(root, "/B.TXT", 0o644).map_err(fs_error)?;
    let block = alloc::vec![0xA5u8; 20 * 1024];
    vfs.write(root, "/B.TXT", 0, &block).map_err(fs_error)?;
    // And appending to the log up to the cap still works.
    let left = CAP - log - block.len();
    vfs.write(root, "/LOG.TXT", log as u64, &alloc::vec![1u8; left])
        .map_err(fs_error)?;
    check!(
        vfs.write(root, "/LOG.TXT", (log + left) as u64, b"x").err() == Some(FsError::NoSpace),
        "the cap on the lengths was not enforced"
    );
    check!(
        overlay.usage().0 == CAP,
        "usage after filling: {:?}",
        overlay.usage()
    );
    vfs.unlink(root, "/LOG.TXT").map_err(fs_error)?;
    vfs.unlink(root, "/B.TXT").map_err(fs_error)?;
    check!(overlay.usage().0 == 0, "unlink did not release the bytes");
    Ok(())
}
