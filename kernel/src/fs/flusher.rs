//! The periodic flusher: bounds how much a crash can lose.
//!
//! Cached ext2 volumes keep writes in memory until a commit
//! (`libs/ext2fs/src/commit.rs`). `sync`, `fsync`, unmount and the power path
//! commit explicitly; this flusher commits every mount at least every
//! [`INTERVAL_TICKS`] so a crash loses at most about that much work. It runs
//! from the kernel task's loop ([`service`] in `mux.rs`), never waits for a
//! busy VFS (it retries shortly instead), and leaves volumes flagged dirty:
//! only a sync marks one clean.
//!
//! It is also the memory-pressure hook: while free frames are short it asks
//! every cache to give its clean pages back after writing back.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::mem;

/// Most time between two writebacks of a mount: 5 s of 100 Hz ticks.
pub const INTERVAL_TICKS: u64 = 500;
/// Retry delay when the VFS was busy.
const RETRY_TICKS: u64 = 10;

/// The tick at which the next writeback is due.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Write back every mount when due. Cheap when it is not.
pub fn service() {
    // Dead user-space filesystems leave the mount tables here, never
    // waiting for a busy table either.
    super::fuse::reap();
    let now = crate::task::ticks();
    if now < NEXT.load(Ordering::Relaxed) {
        return;
    }
    // Stores through shared file mappings reach the file first, so the
    // commit below covers them.
    super::openfile::writeback_all(false);
    let pressure = under_pressure();
    let filesystems = super::try_with(|vfs| vfs.try_filesystems()).flatten();
    let next = match filesystems.map(|list| super::vfs::writeback(list, pressure)) {
        // A failure is logged by the volume and kept for the next `sync`,
        // which is where a caller learns of it.
        Some(_) => INTERVAL_TICKS,
        None => RETRY_TICKS,
    };
    NEXT.store(now + next, Ordering::Relaxed);
    report_waits(now);
}

/// Every 30 s at most: the filesystem lock waits' totals (`FS:WAITS`), when
/// they moved.
fn report_waits(now: u64) {
    static NEXT_REPORT: AtomicU64 = AtomicU64::new(0);
    if now >= NEXT_REPORT.load(Ordering::Relaxed) {
        NEXT_REPORT.store(now + 6 * INTERVAL_TICKS, Ordering::Relaxed);
        super::waits::report();
    }
}

/// At the end of every syscall (both ABIs): commit the volumes on provider
/// disks whose deferred writeback is due (`fs/ext2/deferred.rs`, issue #940),
/// if the calling task is one that may. The mount table is held only to copy
/// its list, and never waited for, so the commit holds no lock but the
/// volume's own gate. Nothing due costs one load and a compare.
pub fn deferred_service() {
    let now = crate::task::ticks();
    if !super::ext2::claim_deferred(now) {
        return;
    }
    // Stores through shared mappings first, as the kernel task's round does
    // for other volumes: it skips these, and parks a dead task's pages.
    super::openfile::writeback_all(true);
    match super::try_with(|vfs| vfs.try_filesystems()).flatten() {
        Some(filesystems) => {
            for fs in filesystems {
                fs.writeback_deferred();
            }
        }
        None => super::ext2::note_deferred_due(now + RETRY_TICKS),
    }
}

/// Whether free frames are short (under 1/16 of all of them): caches then
/// give back their clean pages.
pub fn under_pressure() -> bool {
    let stats = mem::frame_stats();
    stats.free < stats.total / 16
}
