//! Renaming a regular file (or a symbolic link), ordered for crash safety.
//!
//! The write-temp-then-rename pattern (`confd`'s store, issue #407) relies on
//! a rename leaving the file reachable after a power cut at *any* write. ext2
//! has no journal, so that comes from ordering alone, as in Linux's
//! `ext2_rename`:
//!
//! 1. the file gains a link, so it may briefly have two names;
//! 2. the new name is made: an existing destination entry is retargeted in
//!    place (one block write: the commit point), otherwise a new entry is added;
//! 3. the old name is removed and the extra link dropped;
//! 4. only then is the replaced file released.
//!
//! A cut before 2 leaves the old state, after 2 the file under both names with
//! a link count of two, so unlinking either leaves the other intact. Through
//! the block cache the steps are kept apart by [`Ext2::barrier`]s, which give
//! the same guarantee (the cache otherwise orders by block kind). The worst
//! case is a leaked link count or an unreferenced victim inode (space, never
//! data). Directories keep the general path in `rename.rs` (their link counts
//! carry `..` bookkeeping).

use super::*;

/// One side of a rename: the parent directory and the name in it.
pub(super) struct Side<'a> {
    pub(super) parent_ino: u32,
    pub(super) parent: &'a mut [u8; INODE_CORE_SIZE],
    pub(super) name: &'a str,
}

impl Ext2 {
    /// Move `child_ino`, a regular file, symbolic link or FIFO whose entries carry
    /// `file_type`, from `from` to `to`, replacing one already there. The caller holds the volume lock and has checked
    /// both parents are directories.
    pub(super) fn rename_file(
        &self,
        from: Side<'_>,
        to: Side<'_>,
        child_ino: u32,
        child: &mut [u8; INODE_CORE_SIZE],
        file_type: u8,
    ) -> Result<(), Ext2Error> {
        let same_dir = from.parent_ino == to.parent_ino;
        let victim = match self.find_entry(to.parent_ino, to.name) {
            Ok((existing, _)) if existing == child_ino => return Ok(()), // already linked there
            Ok((existing, _)) => {
                let inode = self.read_inode(existing)?;
                match kind_from_mode(le16(&inode, INO_MODE)) {
                    Some(FileKind::File | FileKind::Symlink | FileKind::Fifo) => {
                        Some((existing, inode))
                    }
                    Some(FileKind::Dir) => return Err(Ext2Error::IsDir),
                    None => return Err(Ext2Error::NotSupported),
                }
            }
            Err(Ext2Error::NotFound) => None,
            Err(error) => return Err(error),
        };

        // 1. A second link for the moment the file has two names.
        let links = le16(child, INO_LINKS);
        put16(
            child,
            INO_LINKS,
            links.checked_add(1).ok_or(Ext2Error::Invalid)?,
        );
        touch(child, self.now());
        self.write_inode(child_ino, child)?;

        // 2. The new name: the commit point.
        let linked = match victim {
            Some(_) => self.retarget_entry(to.parent_ino, to.parent, to.name, child_ino, file_type),
            None => self.add_entry(to.parent_ino, to.parent, to.name, child_ino, file_type),
        };
        // The entry's block write is the commit; the directory's timestamp
        // write after it can still fail. If the name is on disk the rename
        // has committed, so go on instead of rolling the link count back
        // under two names.
        let committed = matches!(
            self.find_entry(to.parent_ino, to.name),
            Ok((found, _)) if found == child_ino
        );
        if let (Err(error), false) = (linked, committed) {
            put16(child, INO_LINKS, links);
            let _ = self.write_inode(child_ino, child);
            return Err(error);
        }
        if same_dir {
            // Two in-memory copies of one inode: `add_entry` may have grown
            // the directory, which the stale copy must not write back over.
            *from.parent = *to.parent;
        }

        if let Some((lost, inode)) = &victim {
            if le16(inode, INO_LINKS) <= 1 {
                self.forget_new_inode(*lost);
            }
        }

        // 3. Drop the old name and the extra link. If the old name cannot be
        // removed, the file keeps both names (and both links), but the new
        // name is committed: the victim lost its entry, so it is released
        // before the error is returned instead of leaking until an fsck.
        // Cached, each step reaches the disk before the next starts: the new
        // name before the old one goes, the old one before the link count
        // drops (see [`Ext2::barrier`]).
        let removed = self
            .barrier()
            .and_then(|()| self.remove_entry(from.parent_ino, from.parent, from.name))
            .and_then(|_| self.barrier());
        if let Err(error) = removed {
            if let Some((existing, mut inode)) = victim {
                let _ = self.release_link(existing, &mut inode);
            }
            return Err(error);
        }
        put16(child, INO_LINKS, links);
        let settled = self.write_inode(child_ino, child);

        // 4. Release what the new name replaced, even if the link count above
        // could not be written: the committed name must not leave it leaking.
        if let Some((existing, mut inode)) = victim {
            self.release_link(existing, &mut inode)?;
        }
        settled
    }

    /// Drop one link of file `ino`, freeing it with its last name.
    fn release_link(&self, ino: u32, inode: &mut [u8; INODE_CORE_SIZE]) -> Result<(), Ext2Error> {
        let links = le16(inode, INO_LINKS);
        if links <= 1 {
            put16(inode, INO_LINKS, 0);
            put32(inode, INO_DTIME, self.now());
            self.free_inode_blocks(ino, inode)?;
            self.free_inode(ino, false)
        } else {
            put16(inode, INO_LINKS, links - 1);
            put32(inode, INO_CTIME, self.now());
            self.write_inode(ino, inode)
        }
    }

    /// Point the existing entry `name` in directory `dir_ino` at `child_ino`,
    /// in place: one block write, so the name never disappears.
    fn retarget_entry(
        &self,
        dir_ino: u32,
        dir: &mut [u8; INODE_CORE_SIZE],
        name: &str,
        child_ino: u32,
        file_type: u8,
    ) -> Result<(), Ext2Error> {
        if self.read_only {
            return Err(Ext2Error::ReadOnly);
        }
        self.check_not_indexed(dir)?;
        let size = self.block_size as usize;
        let file_type = if self.has_file_type { file_type } else { 0 };
        for block in self.dir_blocks(dir)? {
            self.pace();
            let mut buf = [0u8; MAX_BLOCK_SIZE];
            self.read_block(u64::from(block), &mut buf[..size])?;
            let mut offset = 0usize;
            while offset + DE_HEADER <= size {
                let entry_ino = le32(&buf, offset + DE_INO);
                let rec_len = le16(&buf, offset + DE_REC_LEN) as usize;
                let name_len = buf[offset + DE_NAME_LEN] as usize;
                if rec_len < DE_HEADER
                    || !rec_len.is_multiple_of(4)
                    || offset + rec_len > size
                    || name_len > rec_len - DE_HEADER
                {
                    return Err(Ext2Error::Invalid);
                }
                let entry_name = &buf[offset + DE_HEADER..offset + DE_HEADER + name_len];
                if entry_ino != 0 && entry_name == name.as_bytes() {
                    put32(&mut buf, offset + DE_INO, child_ino);
                    buf[offset + DE_FILE_TYPE] = file_type;
                    self.write_block(u64::from(block), &buf[..size])?;
                    touch(dir, self.now());
                    return self.write_inode(dir_ino, dir);
                }
                offset += rec_len;
            }
        }
        Err(Ext2Error::NotFound)
    }
}
