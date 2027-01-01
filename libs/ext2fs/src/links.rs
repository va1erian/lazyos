//! Creating and removing names: `create`, `mkfifo`, `mkdir`, `link` and `unlink`
//! (`symlink.rs` makes symbolic links).

use super::*;

impl Ext2 {
    /// Create an empty regular file owned by `owner`.
    pub fn create(&self, path: &str, mode: u16, owner: Owner) -> Result<InodeMeta, Ext2Error> {
        self.create_empty(path, S_IFREG | (mode & 0o7777), FT_REGULAR, owner)
    }

    /// Create a FIFO owned by `owner`: an inode that never has a block.
    pub fn mkfifo(&self, path: &str, mode: u16, owner: Owner) -> Result<InodeMeta, Ext2Error> {
        self.create_empty(path, S_IFIFO | (mode & 0o7777), FT_FIFO, owner)
    }

    /// A new inode of `type_and_mode` with no blocks, named by an entry of
    /// `file_type`.
    fn create_empty(
        &self,
        path: &str,
        type_and_mode: u16,
        file_type: u8,
        owner: Owner,
    ) -> Result<InodeMeta, Ext2Error> {
        let _guard = self.lock.lock();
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
        put16(&mut inode, INO_MODE, type_and_mode);
        put16(&mut inode, INO_UID, owner.uid as u16);
        put16(&mut inode, INO_GID, owner.gid as u16);
        put16(&mut inode, INO_LINKS, 1);
        let time = self.now();
        put32(&mut inode, INO_ATIME, time);
        touch(&mut inode, time);
        if let Err(error) = self.write_inode(ino, &inode) {
            let _ = self.free_inode(ino, false);
            return Err(error);
        }
        match self.commit_entry(parent_ino, &mut parent, name, ino, file_type) {
            Ok(()) => self.meta_of(ino),
            Err(error) => {
                // Roll the fresh inode back; no name reached the disk.
                self.abandon_inode(ino, &inode, false);
                Err(error)
            }
        }
    }

    /// Give back an inode a failed `create` or `mkdir` had written: it goes
    /// dead in the cache (no links, a deletion time, no blocks; the
    /// generation stays for [`Ext2::next_generation`]) before its number is
    /// freed, as `unlink` leaves one, so no commit puts a live-looking inode
    /// in a free slot for the next owner of the number to find
    /// (`cache/fresh.rs` relies on a free slot never holding a link count).
    pub(super) fn abandon_inode(&self, ino: u32, inode: &[u8; INODE_CORE_SIZE], is_dir: bool) {
        let mut dead = [0u8; INODE_CORE_SIZE];
        put32(&mut dead, INO_GENERATION, le32(inode, INO_GENERATION));
        put32(&mut dead, INO_DTIME, self.now());
        let _ = self.write_inode(ino, &dead);
        let _ = self.free_inode(ino, is_dir);
    }

    /// Create an empty directory owned by `owner`.
    pub fn mkdir(&self, path: &str, mode: u16, owner: Owner) -> Result<InodeMeta, Ext2Error> {
        let _guard = self.lock.lock();
        let _scope = self.op_scope();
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
        // The new child makes the parent worth one more link; check before
        // allocating so a full link count leaks nothing.
        let parent_links = le16(&parent, INO_LINKS)
            .checked_add(1)
            .ok_or(Ext2Error::Invalid)?;
        let ino = self.alloc_inode(true)?;
        let block = match self.alloc_block() {
            Ok(block) => block,
            Err(error) => {
                let _ = self.free_inode(ino, true);
                return Err(error);
            }
        };
        let size = self.block_size as usize;
        let mut dir = [0u8; MAX_BLOCK_SIZE];
        put32(&mut dir, DE_INO, ino);
        put16(&mut dir, DE_REC_LEN, 12);
        dir[DE_NAME_LEN] = 1;
        let dir_type = if self.has_file_type { FT_DIRECTORY } else { 0 };
        dir[DE_FILE_TYPE] = dir_type;
        dir[DE_HEADER] = b'.';
        let dotdot = DE_HEADER + 4; // aligned start of the `..` record
        put32(&mut dir, dotdot + DE_INO, parent_ino);
        put16(&mut dir, dotdot + DE_REC_LEN, (size - dotdot) as u16);
        dir[dotdot + DE_NAME_LEN] = 2;
        dir[dotdot + DE_FILE_TYPE] = dir_type;
        dir[dotdot + DE_HEADER] = b'.';
        dir[dotdot + DE_HEADER + 1] = b'.';
        if let Err(error) = self.write_block(u64::from(block), &dir[..size]) {
            let _ = self.free_block(block);
            let _ = self.free_inode(ino, true);
            return Err(error);
        }

        let mut inode = [0u8; INODE_CORE_SIZE];
        put32(&mut inode, INO_GENERATION, self.next_generation(ino));
        put16(&mut inode, INO_MODE, S_IFDIR | (mode & 0o7777));
        put16(&mut inode, INO_UID, owner.uid as u16);
        put16(&mut inode, INO_GID, owner.gid as u16);
        put32(&mut inode, INO_SIZE, self.block_size);
        put16(&mut inode, INO_LINKS, 2); // `.` and the parent's entry
        put32(&mut inode, INO_BLOCKS, self.block_size / SECTOR_SIZE as u32);
        put32(&mut inode, INO_BLOCK, block);
        let time = self.now();
        put32(&mut inode, INO_ATIME, time);
        touch(&mut inode, time);
        if let Err(error) = self.write_inode(ino, &inode) {
            let _ = self.free_block(block);
            let _ = self.free_inode(ino, true);
            return Err(error);
        }

        // The parent's count covers the new `..` before the entry makes the
        // child reachable: a cut in between leaks a count, never undercounts.
        let parent_before = le16(&parent, INO_LINKS);
        put16(&mut parent, INO_LINKS, parent_links);
        let raised = self
            .write_inode(parent_ino, &parent)
            .and_then(|()| self.barrier());
        if let Err(error) = raised {
            put16(&mut parent, INO_LINKS, parent_before);
            let _ = self.write_inode(parent_ino, &parent);
            let _ = self.free_block(block);
            self.abandon_inode(ino, &inode, true);
            return Err(error);
        }
        match self.commit_entry(parent_ino, &mut parent, name, ino, FT_DIRECTORY) {
            Ok(()) => self.meta_of(ino),
            Err(error) => {
                put16(&mut parent, INO_LINKS, parent_before);
                let _ = self.write_inode(parent_ino, &parent);
                let _ = self.free_block(block);
                self.abandon_inode(ino, &inode, true);
                Err(error)
            }
        }
    }

    /// Give the regular file or symbolic link at `existing` a second name, `new_path`.
    ///
    /// Ordered for crash safety: the inode's link count rises first and is on
    /// the disk (a [`barrier`](Ext2::barrier) when cached) before the entry
    /// appears, so a power cut leaves the count too high (a leak) at worst,
    /// never lower than the number of names. That is for a file whose inode
    /// is on the disk: one that no writeback has written since it was made
    /// ([`Ext2::inode_is_fresh`]) has no count there to be too low, and its
    /// second name may follow at once, in the class of its first (a cache
    /// that links each file it just made would otherwise write the file back
    /// under the volume lock every time). A file with [`MAX_LINKS`] names
    /// already is [`Ext2Error::TooManyLinks`], as Linux's ext2 answers.
    pub fn link(&self, existing: &str, new_path: &str) -> Result<(), Ext2Error> {
        let _guard = self.lock.lock();
        let _scope = self.op_scope();
        let ino = self.resolve(existing)?;
        let mut inode = self.read_inode(ino)?;
        let kind = kind_from_mode(le16(&inode, INO_MODE)).ok_or(Ext2Error::NotSupported)?;
        if kind == FileKind::Dir {
            return Err(Ext2Error::IsDir);
        }
        let (parent_path, name) = split_parent(new_path)?;
        let parent_ino = self.resolve(parent_path)?;
        let mut parent = self.read_inode(parent_ino)?;
        if kind_from_mode(le16(&parent, INO_MODE)) != Some(FileKind::Dir) {
            return Err(Ext2Error::NotDir);
        }
        if self.find_entry(parent_ino, name).is_ok() {
            return Err(Ext2Error::Exists);
        }
        let links = le16(&inode, INO_LINKS);
        if links >= MAX_LINKS {
            return Err(Ext2Error::TooManyLinks);
        }
        put16(&mut inode, INO_LINKS, links + 1);
        // A new name changes the inode, not its contents: `ctime` only.
        put32(&mut inode, INO_CTIME, self.now());
        self.write_inode(ino, &inode)?;
        // Asked after the write above, which can only clear freshness (a
        // writeback it triggers), never set it.
        let ordered = if self.inode_is_fresh(ino) {
            Ok(())
        } else {
            self.barrier()
        };
        let added = ordered
            .and_then(|()| self.commit_entry(parent_ino, &mut parent, name, ino, entry_type(kind)));
        if let Err(error) = added {
            put16(&mut inode, INO_LINKS, links);
            let _ = self.write_inode(ino, &inode);
            return Err(error);
        }
        Ok(())
    }

    /// Remove the file or symbolic link at `path` (its blocks and inode go
    /// with the last name). A link is removed itself, never what it names.
    pub fn unlink(&self, path: &str) -> Result<(), Ext2Error> {
        self.unlink_inner(path, false)
    }

    /// Remove a file the host parked under its reserved orphan name. A file
    /// on its last link is deleted inode-first, so a stop part-way can be
    /// resumed by [`Ext2::reclaim_orphans`] (see `orphans.rs`); one with more
    /// links is unlinked like any other.
    pub fn unlink_parked(&self, path: &str) -> Result<(), Ext2Error> {
        self.unlink_inner(path, true)
    }

    fn unlink_inner(&self, path: &str, parked: bool) -> Result<(), Ext2Error> {
        let _guard = self.lock.lock();
        let _scope = self.op_scope();
        let (parent_path, name) = split_parent(path)?;
        let parent_ino = self.resolve(parent_path)?;
        let mut parent = self.read_inode(parent_ino)?;
        if kind_from_mode(le16(&parent, INO_MODE)) != Some(FileKind::Dir) {
            return Err(Ext2Error::NotDir);
        }
        let (child_ino, _) = self.find_entry(parent_ino, name)?;
        let mut child = self.read_inode(child_ino)?;
        match kind_from_mode(le16(&child, INO_MODE)) {
            Some(FileKind::File | FileKind::Symlink | FileKind::Fifo) => {}
            Some(FileKind::Dir) | None => return Err(Ext2Error::IsDir),
        }
        if parked && le16(&child, INO_LINKS) <= 1 {
            // A parked orphan is deleted inode-first so a stop can be resumed.
            return self.discard_orphan(parent_ino, &mut parent, name, child_ino, &mut child);
        }
        self.remove_entry(parent_ino, &mut parent, name)?;
        if le16(&child, INO_LINKS) <= 1 {
            self.forget_new_inode(child_ino);
        }
        // The entry must be on the disk before the count drops (or the inode
        // is freed): a cut in between then leaves a count too high, never one
        // below its names (see [`Ext2::barrier`]).
        self.barrier()?;
        let links = le16(&child, INO_LINKS);
        if links <= 1 {
            // Last link: release the data blocks, then the inode itself.
            put16(&mut child, INO_LINKS, 0);
            put32(&mut child, INO_DTIME, self.now());
            self.free_inode_blocks(child_ino, &mut child)?;
            self.free_inode(child_ino, false)?;
        } else {
            put16(&mut child, INO_LINKS, links - 1);
            // One name fewer changes the inode, not its contents.
            put32(&mut child, INO_CTIME, self.now());
            self.write_inode(child_ino, &child)?;
        }
        Ok(())
    }
}
