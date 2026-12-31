//! The block map: logical file block -> physical block through the inode's
//! direct slots and its single/double/triple indirect trees.
//!
//! An indirect slot roots a tree of pointer tables `depth` levels deep, and a
//! table holds `ptrs_per_block` pointers. A logical block is therefore
//! addressed by a slot plus one table offset per level (a "path"); reading,
//! allocating and truncating all walk the same path shape.

use super::*;

/// Where one logical block hangs off the inode.
struct BlockPath {
    /// Index into the inode's fifteen block slots.
    slot: u32,
    /// Tables between the slot and the data block (`0` for a direct slot).
    depth: usize,
    /// Pointer offset inside the table at each level, outermost first.
    offsets: [u32; MAX_DEPTH],
}

impl Ext2 {
    /// The block pointer in inode slot `index`, or 0 (no block) for a fast
    /// symbolic link, whose slots hold its target's text (`symlink.rs`). The
    /// one place the slots are read as pointers, so nothing frees or claims a
    /// block a target happens to spell.
    pub(super) fn direct_ptr(&self, inode: &[u8; INODE_CORE_SIZE], index: u32) -> u32 {
        if symlink::is_fast(inode, self.block_size) {
            return 0;
        }
        le32(inode, INO_BLOCK + index as usize * 4)
    }

    /// Locate logical block `index`: peel off the direct slots, then walk the
    /// indirect depths, each of which covers `ptrs_per_block` times the last.
    fn locate(&self, index: u32) -> Result<BlockPath, Ext2Error> {
        if index < DIRECT_BLOCKS {
            return Ok(BlockPath {
                slot: index,
                depth: 0,
                offsets: [0; MAX_DEPTH],
            });
        }
        let ptrs = u64::from(self.ptrs_per_block);
        let mut rest = u64::from(index - DIRECT_BLOCKS);
        let mut span = ptrs; // blocks reachable through one slot at this depth
        for depth in 1..=MAX_DEPTH {
            if rest < span {
                // `rest` written in base `ptrs` is the offset at each level.
                let mut offsets = [0u32; MAX_DEPTH];
                for offset in offsets[..depth].iter_mut().rev() {
                    *offset = (rest % ptrs) as u32;
                    rest /= ptrs;
                }
                return Ok(BlockPath {
                    slot: SINGLE_INDIRECT_SLOT + depth as u32 - 1,
                    depth,
                    offsets,
                });
            }
            rest -= span;
            span *= ptrs;
        }
        Err(Ext2Error::NoSpace)
    }

    /// The logical block holding byte `position`, or [`Ext2Error::NotSupported`]
    /// when the position lies beyond what the block map can address. A plain
    /// `as u32` would silently alias a huge offset onto a low block.
    pub(super) fn block_index(&self, position: u64) -> Result<u32, Ext2Error> {
        u32::try_from(position / u64::from(self.block_size)).map_err(|_| Ext2Error::NotSupported)
    }

    /// Resolve logical block `index`; `0` means a hole. Indices beyond the
    /// triple-indirect range are refused rather than misread.
    pub(super) fn block_map(
        &self,
        inode: &[u8; INODE_CORE_SIZE],
        index: u32,
    ) -> Result<u32, Ext2Error> {
        let path = self.locate(index).map_err(|_| Ext2Error::NotSupported)?;
        let size = self.block_size as usize;
        let mut table = [0u8; MAX_BLOCK_SIZE];
        let mut block = self.direct_ptr(inode, path.slot);
        for &offset in &path.offsets[..path.depth] {
            if block == 0 {
                return Ok(0); // a hole anywhere on the path is a hole
            }
            self.read_block(u64::from(block), &mut table[..size])?;
            block = le32(&table, offset as usize * 4);
        }
        Ok(block)
    }

    /// Resolve logical block `index` like [`Ext2::block_map`], keeping the
    /// last pointer table of the walk in `memo`: consecutive blocks share it
    /// (one table maps `ptrs_per_block` of them), so a sequential reader reads
    /// each table once instead of once per block. Valid only while the volume
    /// lock is held and the inode does not change (one read call).
    pub(super) fn block_map_memo(
        &self,
        inode: &[u8; INODE_CORE_SIZE],
        index: u32,
        memo: &mut MapMemo,
    ) -> Result<u32, Ext2Error> {
        let path = self.locate(index).map_err(|_| Ext2Error::NotSupported)?;
        if path.depth == 0 {
            return Ok(self.direct_ptr(inode, path.slot));
        }
        let size = self.block_size as usize;
        let last = path.offsets[path.depth - 1] as usize * 4;
        // The leaf table depends on every offset but the last.
        let mut prefix = [0u32; MAX_DEPTH];
        prefix[..path.depth - 1].copy_from_slice(&path.offsets[..path.depth - 1]);
        let key = (path.slot, path.depth, prefix);
        if memo.key == Some(key) {
            return Ok(le32(&memo.table, last));
        }
        // The table is about to be overwritten: forget whose it was, so a
        // hole or a failed read part-way never leaves it answering for a key.
        memo.key = None;
        let mut block = self.direct_ptr(inode, path.slot);
        for &offset in &path.offsets[..path.depth - 1] {
            if block == 0 {
                return Ok(0); // a hole anywhere on the path is a hole
            }
            self.read_block(u64::from(block), &mut memo.table[..size])?;
            block = le32(&memo.table, offset as usize * 4);
        }
        if block == 0 {
            return Ok(0);
        }
        self.read_block(u64::from(block), &mut memo.table[..size])?;
        memo.key = Some(key);
        Ok(le32(&memo.table, last))
    }

    /// Account one newly allocated block in `i_blocks` (512-byte units).
    pub(super) fn add_inode_sectors(
        &self,
        inode: &mut [u8; INODE_CORE_SIZE],
    ) -> Result<(), Ext2Error> {
        let sectors = self.block_size / SECTOR_SIZE as u32;
        let value = le32(inode, INO_BLOCKS)
            .checked_add(sectors)
            .ok_or(Ext2Error::Invalid)?;
        put32(inode, INO_BLOCKS, value);
        Ok(())
    }

    /// Allocate a block and zero it on disk. Zeroing happens before the block
    /// is linked anywhere (see [`Ext2::zero_block`]); a failure returns the
    /// block so it is not leaked.
    fn alloc_zeroed(&self) -> Result<u32, Ext2Error> {
        let block = self.alloc_block()?;
        if let Err(error) = self.zero_block(u64::from(block)) {
            let _ = self.free_block(block);
            return Err(error);
        }
        Ok(block)
    }

    /// Resolve logical block `index` for writing, allocating the data block and
    /// any missing tables on its path. Returns `(block, fresh)` so the caller
    /// can skip reading a brand-new (zeroed) block before a short write.
    ///
    /// Every new block is zeroed before the pointer to it is written, and a
    /// new table's parent pointer is written last, so a failure part-way
    /// leaves only whole, valid links behind. Blocks linked into the in-memory
    /// `inode` are the caller's to persist (the write path always does).
    pub(super) fn ensure_block(
        &self,
        inode: &mut [u8; INODE_CORE_SIZE],
        index: u32,
    ) -> Result<(u32, bool), Ext2Error> {
        if self.read_only {
            return Err(Ext2Error::ReadOnly);
        }
        let path = self.locate(index)?;
        let mut block = self.direct_ptr(inode, path.slot);
        let mut fresh = block == 0;
        if fresh {
            block = self.alloc_zeroed()?;
            put32(inode, INO_BLOCK + path.slot as usize * 4, block);
            self.add_inode_sectors(inode)?;
        }
        for &offset in &path.offsets[..path.depth] {
            (block, fresh) = self.ensure_child(inode, block, fresh, offset)?;
        }
        Ok((block, fresh))
    }

    /// Resolve pointer `offset` of `table`, allocating and linking a zeroed
    /// child when it is empty. `table_is_new` skips reading a table that was
    /// just zeroed. Returns the child and whether it was just allocated.
    fn ensure_child(
        &self,
        inode: &mut [u8; INODE_CORE_SIZE],
        table_block: u32,
        table_is_new: bool,
        offset: u32,
    ) -> Result<(u32, bool), Ext2Error> {
        let size = self.block_size as usize;
        let mut table = [0u8; MAX_BLOCK_SIZE];
        if !table_is_new {
            self.read_block(u64::from(table_block), &mut table[..size])?;
        }
        let slot = offset as usize * 4;
        let existing = le32(&table, slot);
        if existing != 0 {
            return Ok((existing, false));
        }
        let child = self.alloc_zeroed()?;
        put32(&mut table, slot, child);
        if let Err(error) = self.write_block(u64::from(table_block), &table[..size]) {
            let _ = self.free_block(child);
            return Err(error);
        }
        self.add_inode_sectors(inode)?;
        Ok((child, true))
    }
}

/// The leaf pointer table a [`Ext2::block_map_memo`] walk ended at, and
/// where it hangs (slot, depth, the offsets above it).
pub(super) struct MapMemo {
    key: Option<(u32, usize, [u32; MAX_DEPTH])>,
    table: [u8; MAX_BLOCK_SIZE],
}

impl MapMemo {
    pub(super) fn new() -> MapMemo {
        MapMemo {
            key: None,
            table: [0; MAX_BLOCK_SIZE],
        }
    }
}

/// How many of `len` bytes written at `offset` fit under [`MAX_FILE_SIZE`]: a
/// write straddling the cap is short, one wholly past it is [`Ext2Error::NoSpace`].
pub(super) fn writable_len(offset: u64, len: usize) -> Result<usize, Ext2Error> {
    if offset >= MAX_FILE_SIZE {
        return Err(Ext2Error::NoSpace);
    }
    Ok(len.min(usize::try_from(MAX_FILE_SIZE - offset).unwrap_or(usize::MAX)))
}
