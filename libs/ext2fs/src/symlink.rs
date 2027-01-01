//! Symbolic links: `symlink` and `read_link`.
//!
//! The on-disk format is ext2's own, so a volume moves between LazyOS, Linux
//! and `e2fsck` unchanged. The target is the inode's contents and `i_size` its
//! length. A target shorter than the 60 bytes of the block slots is stored in
//! them (a *fast* link, which owns no block: `i_blocks` is 0); a longer one, up
//! to one byte less than a block, has a data block of its own (a *slow* link).
//!
//! **The slots of a fast link are text, not block numbers.** Everything that
//! walks an inode's blocks (freeing, orphan reclaim, repair) reads the slots
//! through [`Ext2::direct_ptr`], which answers "no block" for a fast link, so
//! no path can mistake a target for a list of blocks to free.
//!
//! This library stores links and never follows one: a path that runs *through*
//! a link is [`Ext2Error::NotDir`], and an operation on file contents refuses
//! one. Following is the host's decision, because it is one about access
//! (`docs/architecture/symlinks.md`).

use super::*;

/// Bytes of the fifteen block slots, where a fast link keeps its target.
const SLOT_BYTES: usize = BLOCK_SLOTS as usize * 4;

/// Whether `inode` is a symbolic link whose target lives in its block slots.
///
/// Linux's test (`ext2_inode_is_fast_symlink`): a link that owns no block. An
/// extended-attribute block counts in `i_blocks` too and is not the target's.
pub(super) fn is_fast(inode: &[u8; INODE_CORE_SIZE], block_size: u32) -> bool {
    let attributes = if le32(inode, INO_FILE_ACL) != 0 {
        block_size / SECTOR_SIZE as u32
    } else {
        0
    };
    is_link(inode) && le32(inode, INO_BLOCKS) == attributes
}

fn is_link(inode: &[u8; INODE_CORE_SIZE]) -> bool {
    kind_from_mode(le16(inode, INO_MODE)) == Some(FileKind::Symlink)
}

impl Ext2 {
    /// Create the symbolic link `path` holding `target`, owned by `owner`.
    ///
    /// The target is stored as given: it need not exist, and nothing here
    /// looks at what it names. An empty one is [`Ext2Error::Invalid`], as is
    /// one holding a NUL (no reader could see past it); one that does not fit
    /// in a block with its terminator is [`Ext2Error::NameTooLong`].
    ///
    /// Written in `create`'s order, so a stop part-way leaks at worst: the
    /// target's block, the inode, then the entry that makes it reachable.
    pub fn symlink(&self, path: &str, target: &str, owner: Owner) -> Result<InodeMeta, Ext2Error> {
        let _guard = self.lock.lock();
        let _scope = self.op_scope();
        if self.read_only {
            return Err(Ext2Error::ReadOnly);
        }
        let text = target.as_bytes();
        if text.is_empty() || text.contains(&0) {
            return Err(Ext2Error::Invalid);
        }
        if text.len() >= self.block_size as usize {
            return Err(Ext2Error::NameTooLong);
        }
        let (parent_path, name) = split_parent(path)?;
        let parent_ino = self.resolve(parent_path)?;
        let mut parent = self.read_inode(parent_ino)?;
        if kind_from_mode(le16(&parent, INO_MODE)) != Some(FileKind::Dir) {
            return Err(Ext2Error::NotDir);
        }
        if self.find_entry(parent_ino, name).is_ok() {
            return Err(Ext2Error::Exists);
        }
        check_owner(owner)?;
        let ino = self.alloc_inode(false)?;
        let mut inode = [0u8; INODE_CORE_SIZE];
        put32(&mut inode, INO_GENERATION, self.next_generation(ino));
        put16(&mut inode, INO_MODE, S_IFLNK | 0o777);
        put16(&mut inode, INO_UID, owner.uid as u16);
        put16(&mut inode, INO_GID, owner.gid as u16);
        put16(&mut inode, INO_LINKS, 1);
        put32(&mut inode, INO_SIZE, text.len() as u32);
        let time = self.now();
        put32(&mut inode, INO_ATIME, time);
        touch(&mut inode, time);
        let block = match self.store_target(&mut inode, text) {
            Ok(block) => block,
            Err(error) => {
                let _ = self.free_inode(ino, false);
                return Err(error);
            }
        };
        let added = self
            .write_inode(ino, &inode)
            .and_then(|()| self.commit_entry(parent_ino, &mut parent, name, ino, FT_SYMLINK));
        if let Err(error) = added {
            // The inode goes dead before its block is free for another owner.
            self.abandon_inode(ino, &inode, false);
            if let Some(block) = block {
                let _ = self.free_block(block);
            }
            return Err(error);
        }
        self.meta_of(ino)
    }

    /// Put `text` in `inode`'s slots, or in a new block they name; returns the
    /// block.
    fn store_target(
        &self,
        inode: &mut [u8; INODE_CORE_SIZE],
        text: &[u8],
    ) -> Result<Option<u32>, Ext2Error> {
        // As Linux, which stores the terminator too: 59 bytes is the longest.
        if text.len() < SLOT_BYTES {
            inode[INO_BLOCK..INO_BLOCK + text.len()].copy_from_slice(text);
            return Ok(None);
        }
        let block = self.alloc_block()?;
        let size = self.block_size as usize;
        let mut data = [0u8; MAX_BLOCK_SIZE];
        data[..text.len()].copy_from_slice(text);
        // Through the metadata path, as a new directory's block: a journaled
        // volume then replays a link with its target or not at all.
        if let Err(error) = self.write_block(u64::from(block), &data[..size]) {
            let _ = self.free_block(block);
            return Err(error);
        }
        put32(inode, INO_BLOCK, block);
        put32(inode, INO_BLOCKS, self.block_size / SECTOR_SIZE as u32);
        Ok(Some(block))
    }

    /// The target of the symbolic link at `path`; [`Ext2Error::Invalid`] for
    /// any other node (`readlink`'s `EINVAL`), and for a target no creation
    /// here could have stored (empty, longer than its space, holding a NUL or
    /// not UTF-8), which is never handed out for a path walk to act on.
    pub fn read_link(&self, path: &str) -> Result<String, Ext2Error> {
        let _guard = self.lock.lock();
        let ino = self.resolve(path)?;
        let inode = self.read_inode(ino)?;
        if !is_link(&inode) {
            return Err(Ext2Error::Invalid);
        }
        let len = le32(&inode, INO_SIZE) as usize;
        let mut data = [0u8; MAX_BLOCK_SIZE];
        let space = if is_fast(&inode, self.block_size) {
            data[..SLOT_BYTES].copy_from_slice(&inode[INO_BLOCK..INO_BLOCK + SLOT_BYTES]);
            SLOT_BYTES
        } else {
            let block = self.block_map(&inode, 0)?;
            if block == 0 {
                return Err(Ext2Error::Invalid);
            }
            let size = self.block_size as usize;
            self.read_block(u64::from(block), &mut data[..size])?;
            size
        };
        // Not `<=`: a target always leaves room for its terminator.
        if len == 0 || len >= space {
            return Err(Ext2Error::Invalid);
        }
        let text = &data[..len];
        if text.contains(&0) {
            return Err(Ext2Error::Invalid);
        }
        core::str::from_utf8(text)
            .map(String::from)
            .map_err(|_| Ext2Error::Invalid)
    }
}
