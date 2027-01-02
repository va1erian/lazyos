//! Inodes no writeback has written since they were allocated.
//!
//! The disk's copy of such an inode's table slot is dead or never used: no
//! link count in it that a second name could outrun. Every inode freed
//! leaves a dead slot (an `unlink` writes no links and a deletion time, a
//! failed `create` or `mkdir` does the same through `Ext2::abandon_inode`)
//! or the slot it had at `format`. `Ext2::link` uses that to skip its
//! barrier: the barrier keeps a second name from reaching the disk ahead of
//! the raised link count, and a file whose own inode is not on the disk yet
//! has no count there to be too low. The new name then stands where the
//! first one already did (`docs/architecture/block-cache.md`), instead of costing a writeback of the file's data and a device flush
//! inside the volume lock (a cache that makes a file and links it a moment
//! later, WebKit's blob storage, did that once per body).
//!
//! The set only ever errs towards *not fresh*: every path that writes an
//! inode-table block removes the inodes in it, before the request is issued
//! (a failed or half-done write still counts), a snapshot taken for a
//! piecewise commit forgets all of them (its pieces write an older version of
//! blocks, at times of their own), and a journaled volume keeps none (its
//! barrier is a no-op).

//!
//! A second set, of the inodes *not written yet*, serves the writeback of a
//! subset (`targeted.rs`). A directory block it writes may name files made a
//! moment ago, and a name whose inode is dead on the disk is a file nothing
//! can open, write or replace until the volume is repaired. So every subset
//! takes these inodes along, each in a state that stands alone
//! ([`standalone`]). This set errs the other way, towards *not written*: an
//! inode leaves it once its slot is on the disk, and a slot that turns out to
//! be alive there is left as it is.

use alloc::vec::Vec;
use core::ops::Range;

use super::BlockCache;
use crate::layout::{
    kind_from_mode, le16, le32, put32, INO_BLOCK, INO_BLOCKS, INO_DIR_ACL, INO_FILE_ACL, INO_LINKS,
    INO_MODE, INO_SIZE,
};
use crate::FileKind;

/// The fifteen block slots.
const SLOTS: Range<usize> = INO_BLOCK..INO_BLOCK + 60;

/// Make `inode`, a new one, fit to be on the disk before its data: a regular
/// file is empty. Anything else has no data (a FIFO), holds it in the inode (a
/// short link) or in a block of no known owner, which every subset writes (a
/// long link, a directory).
///
/// Nor has it extended attributes yet, whatever it is: their block, of
/// `block_sectors`, belongs to the inode, so only the inode's own writeback
/// takes it along.
pub(super) fn standalone(inode: &mut [u8], block_sectors: u32) {
    if le32(inode, INO_FILE_ACL) != 0 {
        let owned = le32(inode, INO_BLOCKS).saturating_sub(block_sectors);
        put32(inode, INO_BLOCKS, owned);
        put32(inode, INO_FILE_ACL, 0);
    }
    if kind_from_mode(le16(inode, INO_MODE)) == Some(FileKind::File) {
        put32(inode, INO_SIZE, 0);
        put32(inode, INO_DIR_ACL, 0);
        put32(inode, INO_BLOCKS, 0);
        inode[SLOTS].fill(0);
    }
}

/// Whether the table entry `inode` names nothing: never used, or freed.
pub(super) fn is_dead(inode: &[u8]) -> bool {
    le16(inode, INO_LINKS) == 0
}

impl BlockCache {
    /// Note that inode `ino`, not a directory's, was just allocated: its
    /// table entry has never been written.
    pub fn mark_inode_fresh(&mut self, ino: u32) {
        if self.journal.is_none() {
            self.fresh_inodes.insert(ino);
            self.unwritten.insert(ino);
        }
    }

    /// Whether no writeback has written inode `ino` since
    /// [`BlockCache::mark_inode_fresh`].
    pub fn inode_is_fresh(&self, ino: u32) -> bool {
        self.fresh_inodes.contains(&ino)
    }

    /// Inode-table block `block` is about to be written whole: every inode
    /// in it may reach the disk.
    pub(super) fn inodes_written(&mut self, block: u64) {
        if self.fresh_inodes.is_empty() {
            return;
        }
        if let Some(range) = self.roles.inodes_of(block) {
            // The inodes of one block, not a walk of the whole set: a
            // writeback runs this for every table block between two pauses.
            let inside: Vec<u32> = self.fresh_inodes.range(range).copied().collect();
            for ino in inside {
                self.fresh_inodes.remove(&ino);
            }
        }
    }

    /// Inode-table block `block` is on the disk as `bytes`. An inode whose
    /// number was taken and whose entry is still to be made stays unwritten.
    pub(super) fn inodes_landed(&mut self, block: u64, bytes: &[u8]) {
        let Some(range) = self.roles.inodes_of(block) else {
            return;
        };
        let (first, entry) = (range.start, self.roles.inode_size as usize);
        for ino in self.unwritten_in(range) {
            if !is_dead(&bytes[(ino - first) as usize * entry..][..entry]) {
                self.unwritten.remove(&ino);
            }
        }
    }

    /// No name is left for inode `ino`, or none was made: nothing on the disk
    /// needs it.
    pub fn inode_is_nameless(&mut self, ino: u32) {
        self.unwritten.remove(&ino);
    }

    /// The inodes of `range` that may not be on the disk yet.
    pub(super) fn unwritten_in(&self, range: Range<u32>) -> Vec<u32> {
        self.unwritten.range(range).copied().collect()
    }

    /// The table entries of `wanted` are about to be written into their
    /// blocks (the rest of those blocks stay as the disk has them).
    pub(super) fn inodes_patched(&mut self, wanted: &[u32]) {
        for ino in wanted {
            self.fresh_inodes.remove(ino);
        }
    }
}
