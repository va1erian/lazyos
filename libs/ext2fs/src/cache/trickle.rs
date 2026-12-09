//! Early writeback of a streaming writer's new blocks, a bounded batch at a
//! time.
//!
//! A writer that dirties block after block (`pkgd` unpacking a package) used
//! to meet the dirty limit once per half a cache and then write all of it
//! back inside one call: 4096 blocks (16 MiB, 70 to 90 requests) on a 1 GiB
//! guest, about 0.11 s of one append holding the volume on an NVMe host while
//! every other caller of it waited. Instead, once a quarter of the dirty
//! limit is dirty, each file write ends by writing back up to one batch
//! (`batch` blocks in at most [`BATCH_REQUESTS`] requests) for every half
//! batch newly dirtied since the last trickle, at most [`MAX_ROUNDS`] batches
//! per write; a writer whose trickles fell short (scattered blocks) catches
//! up over its next writes. One write larger than about three quarters of the
//! dirty limit still meets it in its middle.
//!
//! The trickle runs at the end of a file write (`Ext2::write_data`), never
//! inside [`BlockCache::write`]: in the middle of an operation a new block
//! may still hold the zeros it was allocated with (a data block before its
//! data, an indirect table before its first pointer), and writing it then
//! would put zeros on the disk and leave the real content to be ordered as
//! content, after the inode that reaches it. Between operations every block
//! holds what its operation left in it.
//!
//! It chooses only blocks that may reach the disk at any moment:
//!
//! * on a plain volume, *fresh* blocks ([`Phase::Fresh`]): allocated since
//!   their last writeback, so nothing durable points at them (frees wait for
//!   the commit, so a block is never reused while a durable pointer names
//!   it). Every writeback writes this phase first; a trickle writes part of
//!   it sooner. A fresh indirect or directory block written early may point
//!   at a fresh block that is not on the disk yet, but nothing can make it
//!   reachable before that block is: the cache never drops a dirty block, a
//!   full writeback writes every fresh block before any other phase, a
//!   subset writeback (`targeted.rs`) adds the fresh blocks of every inode it
//!   writes or whose content blocks it writes (a block's owner is the inode
//!   whose operation last wrote it: a file's data and indirect tables are
//!   written only under its own owner, and blocks with no owner are always
//!   included), and no trickle runs while a piecewise
//!   snapshot is pending (its pieces write the versions it saw). Once written,
//!   a block is no longer fresh: a later change is ordered as content, as
//!   after any writeback;
//! * on a journaled volume, *file data*, new or overwritten in place: its
//!   writeback sends every dirty data block home ahead of the transaction
//!   anyway ([`BlockCache::relieve`]), and the transaction never logs it.
//!
//! So a crash at any point leaves what some full writeback cut short could
//! have. One shape becomes more frequent: a block still filling when it is
//! trickled (a file's last data block, an indirect table) takes its later
//! changes as content, after the inode's new size, so a crash between the
//! two shows zeros or a hole where the unsynced data was (and leaks the
//! blocks it reached). Every 5 s commit of a streaming writer already did
//! the same; `fsync` still orders it.
//!
//! A failed request keeps its blocks dirty and is recorded for the next
//! commit to report, as any writeback failure is, without failing the write
//! that happened to start it; no trickle runs again until a writeback of
//! everything it may take succeeds, so a failing disk does not cost every write its timeouts. On a
//! plain volume, overwrites in place and the volume's own metadata (bitmaps,
//! inode tables, superblock) are never trickled: a writer of those still
//! meets the dirty limit, and they wait for the next commit.
//!
//! A cache committed in pieces (`Ext2::writeback_piece`, the kernel's
//! provider disks) is meant to run with trickling off: a finished piecewise
//! commit neither resumes a paused trickle nor clears `dry`, so on such a
//! cache with trickling on, the trickle waits for the next full writeback.

use alloc::vec::Vec;

use super::flush::PACE_EVERY;
use super::roles::Phase;
use super::BlockCache;
use crate::BlockIo;

/// Dirty blocks before trickling starts, as a share of the dirty limit.
const BACKGROUND_DIVISOR: usize = 4;
/// Most requests one batch makes: with the default 256 KiB requests, up to
/// 1 MiB of consecutive blocks, and never more than four requests' worth of
/// time however scattered the blocks are.
const BATCH_REQUESTS: usize = 4;
/// Most batches one write ends with, so a writer that fell behind catches up
/// without one write paying for all of it.
const MAX_ROUNDS: usize = 4;

/// When and how much a writer writes back early.
pub(super) struct Trickle {
    /// Dirty blocks from which a writer trickles (`usize::MAX`: never).
    background: usize,
    /// Most blocks one batch writes.
    batch: usize,
    /// Blocks newly dirtied since the last batch.
    since: usize,
    /// The last scan found nothing that may go early, and no such block has
    /// been written since: skip the scan.
    dry: bool,
    /// A trickle's request failed; none until [`Trickle::written_back`].
    paused: bool,
}

impl Trickle {
    /// The thresholds for a cache with this dirty limit and request size in
    /// blocks; `enabled` false never trickles.
    pub(super) fn new(enabled: bool, dirty_limit: usize, max_run: usize) -> Self {
        let background = match enabled {
            true => (dirty_limit / BACKGROUND_DIVISOR).max(1),
            false => usize::MAX,
        };
        let batch = max_run
            .saturating_mul(BATCH_REQUESTS)
            .min(background)
            .max(1);
        Trickle {
            background,
            batch,
            since: 0,
            dry: false,
            paused: false,
        }
    }

    /// A clean or uncached block turned dirty.
    pub(super) fn newly_dirtied(&mut self) {
        self.since = self.since.saturating_add(1);
    }

    /// A block was written that a trickle may take: `fresh` on a plain
    /// volume, `data` on a journaled one.
    pub(super) fn eligible_written(&mut self, journaled: bool, fresh: bool, data: bool) {
        if (journaled && data) || (!journaled && fresh) {
            self.dry = false;
        }
    }

    /// Everything a trickle may take was written back: a paused trickle may
    /// run again, and nothing dirtied before counts toward the next.
    pub(super) fn written_back(&mut self) {
        self.paused = false;
        self.since = 0;
    }

    fn half(&self) -> usize {
        (self.batch / 2).max(1)
    }
}

impl BlockCache {
    /// A file write ended: once enough blocks are dirty, write back one batch
    /// of blocks that may go early for every half batch newly dirtied (at
    /// most [`MAX_ROUNDS`]).
    pub fn trickle(&mut self, io: &dyn BlockIo) {
        let half = self.trickle.half();
        if self.dirty < self.trickle.background {
            // Blocks dirtied below the mark buy at most one batch above it.
            self.trickle.since = self.trickle.since.min(half);
            return;
        }
        if self.trickle.dry || self.trickle.paused || self.snapshot.is_some() {
            return;
        }
        let rounds = (self.trickle.since / half).min(MAX_ROUNDS);
        // What is left over waits for the next write, at most a write's worth.
        self.trickle.since = (self.trickle.since - rounds * half).min(MAX_ROUNDS * half);
        for _ in 0..rounds {
            if self.dirty < self.trickle.background {
                break;
            }
            let early = self.early_blocks(io);
            if early.is_empty() {
                self.trickle.dry = true;
                break;
            }
            let before = self.stats.written;
            // A failure is in `failed` for the volume to record; the blocks
            // that did not land stay dirty for the next writeback.
            let result = self.write_all(io, &early);
            self.stats.trickled += self.stats.written - before;
            if result.is_err() {
                self.trickle.paused = true;
                break;
            }
        }
    }

    /// Up to `batch` dirty blocks that may reach the disk now, by block, in
    /// at most [`BATCH_REQUESTS`] runs as `write_all` cuts them.
    fn early_blocks(&self, io: &dyn BlockIo) -> Vec<(Phase, u64, usize)> {
        let journaled = self.journal.is_some();
        let mut early: Vec<(Phase, u64, usize)> = Vec::new();
        let (mut runs, mut run_len) = (0, 0);
        for (seen, (&block, &index)) in self.map.iter().enumerate() {
            if seen % PACE_EVERY == 0 {
                io.pace();
            }
            let slot = &self.slots[index];
            if !slot.dirty || slot.snap {
                continue;
            }
            let phase = self.roles.phase(block, slot.fresh);
            if (journaled && slot.data) || (!journaled && phase == Phase::Fresh) {
                let continues = early.last().is_some_and(|&(_, last, _)| last + 1 == block)
                    && run_len < self.max_run;
                if !continues {
                    if runs == BATCH_REQUESTS {
                        break;
                    }
                    runs += 1;
                    run_len = 0;
                }
                run_len += 1;
                early.push((phase, block, index));
                if early.len() >= self.trickle.batch {
                    break;
                }
            }
        }
        early
    }
}
