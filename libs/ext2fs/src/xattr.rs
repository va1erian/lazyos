//! Extended attributes: small named values kept with a file.
//!
//! The on-disk format is Linux's (`xattr/block.rs`): an inode's attributes are
//! together in one block, which `i_file_acl` names and `i_blocks` counts. So
//! they can take no more than a block, names included; one too many is
//! [`Ext2Error::NoSpace`], as on Linux.
//!
//! **Names.** `user.`, `trusted.` and `security.` ones are read and written.
//! Who may is the host's decision, as it is for file contents. Access control
//! lists (`system.posix_acl_*`) and anything else Linux may have left there is
//! kept as found but not shown: this library would not enforce it.
//!
//! **Changing one** writes the whole set to a new block, then the inode that
//! points at it, then frees the old block. That is the order every other block
//! is replaced in, so a power cut leaves the old set or the new one, never a
//! mixture. Only on a full volume is the old block written over, so that an
//! attribute can still be removed there.
//!
//! **Sharing.** Linux lets inodes with equal attributes share a block and
//! counts them in it. This library never makes such a block, but leaves the
//! other owners theirs: a shared one is copied before a change, and freed only
//! by its last owner. The count drops after the pointer is gone, so a cut in
//! between leaves it too high (a block never freed), not too low.
//!
//! **Inodes of 256 bytes** can also hold attributes in their second half, which
//! ext4 uses first. Those are not read here; a file that has some answers
//! [`Ext2Error::NotSupported`] rather than half of its attributes.

use super::*;

mod block;
use block::Item;

/// The longest name, namespace included (Linux's `XATTR_NAME_MAX`).
const MAX_XATTR_NAME: usize = 255;

/// The namespaces handled here, and their numbers in an entry.
const SPACES: [(&str, u8); 3] = [("user.", 1), ("trusted.", 4), ("security.", 6)];

/// Split a name into its namespace's number and the rest.
fn split(name: &str) -> Result<(u8, &[u8]), Ext2Error> {
    if name.len() > MAX_XATTR_NAME {
        return Err(Ext2Error::NameTooLong);
    }
    let (index, rest) = SPACES
        .iter()
        .find_map(|&(prefix, index)| Some((index, name.strip_prefix(prefix)?)))
        .ok_or(Ext2Error::NotSupported)?;
    // A NUL would end the name for every other reader of the volume.
    if rest.is_empty() || rest.contains('\0') {
        return Err(Ext2Error::Invalid);
    }
    Ok((index, rest.as_bytes()))
}

/// The whole name of `item`, if it is one this library hands out.
fn full_name(item: &Item) -> Option<String> {
    let (prefix, _) = SPACES.iter().find(|&&(_, index)| index == item.index)?;
    let rest = core::str::from_utf8(&item.name).ok()?;
    (!rest.is_empty() && !rest.contains('\0')).then(|| alloc::format!("{prefix}{rest}"))
}

impl Ext2 {
    /// The value of the attribute `name` of the node at `path`;
    /// [`Ext2Error::NoAttribute`] when it has none of that name.
    pub fn get_xattr(&self, path: &str, name: &str) -> Result<Vec<u8>, Ext2Error> {
        let _guard = self.lock.lock();
        let (index, rest) = split(name)?;
        let ino = self.resolve(path)?;
        self.attributes(ino, &self.read_inode(ino)?)?
            .into_iter()
            .find(|item| item.index == index && item.name == rest)
            .map(|item| item.value)
            .ok_or(Ext2Error::NoAttribute)
    }

    /// The names of the attributes of the node at `path`.
    pub fn list_xattrs(&self, path: &str) -> Result<Vec<String>, Ext2Error> {
        let _guard = self.lock.lock();
        let ino = self.resolve(path)?;
        let items = self.attributes(ino, &self.read_inode(ino)?)?;
        Ok(items.iter().filter_map(full_name).collect())
    }

    /// Give the node at `path` the attribute `name` with `value`.
    pub fn set_xattr(
        &self,
        path: &str,
        name: &str,
        value: &[u8],
        mode: XattrMode,
    ) -> Result<(), Ext2Error> {
        self.change_attributes(path, name, |items, at, index, rest| {
            match (at, mode) {
                (Some(_), XattrMode::Create) => return Err(Ext2Error::Exists),
                (None, XattrMode::Replace) => return Err(Ext2Error::NoAttribute),
                // No set with it fits; said before the host's heap has to hold
                // a copy.
                _ if value.len() > self.block_size as usize => return Err(Ext2Error::NoSpace),
                (Some(at), _) => items[at].value = value.to_vec(),
                (None, _) => items.push(Item {
                    index,
                    name: rest.to_vec(),
                    value: value.to_vec(),
                }),
            }
            Ok(())
        })
    }

    /// Take the attribute `name` from the node at `path`.
    pub fn remove_xattr(&self, path: &str, name: &str) -> Result<(), Ext2Error> {
        self.change_attributes(path, name, |items, at, _, _| {
            items.remove(at.ok_or(Ext2Error::NoAttribute)?);
            Ok(())
        })
    }

    /// Read the attributes of the node at `path`, let `change` edit them
    /// (given where `name` is among them, and its parts), and store them.
    fn change_attributes(
        &self,
        path: &str,
        name: &str,
        change: impl FnOnce(&mut Vec<Item>, Option<usize>, u8, &[u8]) -> Result<(), Ext2Error>,
    ) -> Result<(), Ext2Error> {
        let _guard = self.lock.lock();
        if self.read_only {
            return Err(Ext2Error::ReadOnly);
        }
        let (index, rest) = split(name)?;
        let ino = self.resolve(path)?;
        let _owner = self.owner_scope(ino);
        let _scope = self.op_scope();
        let mut inode = self.read_inode(ino)?;
        let mut items = self.attributes(ino, &inode)?;
        let at = items
            .iter()
            .position(|item| item.index == index && item.name == rest);
        change(&mut items, at, index, rest)?;
        self.store_attributes(ino, &mut inode, items)
    }

    /// The attributes of inode `ino`.
    fn attributes(&self, ino: u32, inode: &[u8; INODE_CORE_SIZE]) -> Result<Vec<Item>, Ext2Error> {
        if self.has_inline_attributes(ino)? {
            return Err(Ext2Error::NotSupported);
        }
        match le32(inode, INO_FILE_ACL) {
            0 => Ok(Vec::new()),
            block => block::parse(&self.read_attribute_block(block)?),
        }
    }

    fn read_attribute_block(&self, block: u32) -> Result<Vec<u8>, Ext2Error> {
        if block == 0 || block < self.first_data_block || block >= self.blocks_count {
            return Err(Ext2Error::Invalid);
        }
        let mut raw = zeroed(u64::from(self.block_size))?;
        self.read_block(u64::from(block), &mut raw)?;
        Ok(raw)
    }

    /// Make `items` the attributes of inode `ino`, in the order the module
    /// docs give.
    fn store_attributes(
        &self,
        ino: u32,
        inode: &mut [u8; INODE_CORE_SIZE],
        items: Vec<Item>,
    ) -> Result<(), Ext2Error> {
        let old = le32(inode, INO_FILE_ACL);
        let new = if items.is_empty() {
            0
        } else {
            let raw = block::build(items, self.block_size as usize)?;
            self.announce_attributes()?;
            self.place_attributes(old, &raw)?
        };
        let sectors = self.block_size / SECTOR_SIZE as u32;
        let owned = le32(inode, INO_BLOCKS);
        let owned = match (old, new) {
            (0, new) if new != 0 => owned.checked_add(sectors).ok_or(Ext2Error::Invalid)?,
            (old, 0) if old != 0 => owned.saturating_sub(sectors),
            _ => owned,
        };
        put32(inode, INO_BLOCKS, owned);
        put32(inode, INO_FILE_ACL, new);
        put32(inode, INO_CTIME, self.now());
        if let Err(error) = self.write_inode(ino, inode) {
            if new != 0 && new != old {
                let _ = self.free_block(new);
            }
            return Err(error);
        }
        if old != new {
            self.drop_attributes(old)?;
        }
        Ok(())
    }

    /// Write the attribute block `raw` somewhere new, or over `old` when there
    /// is no room and no other inode shares that; returns where.
    fn place_attributes(&self, old: u32, raw: &[u8]) -> Result<u32, Ext2Error> {
        let block = match self.alloc_block() {
            Ok(block) => block,
            Err(Ext2Error::NoSpace) if old != 0 => {
                let held = self.read_attribute_block(old)?;
                if block::sharers(&held) != Some(1) {
                    return Err(Ext2Error::NoSpace);
                }
                self.write_block(u64::from(old), raw)?;
                return Ok(old);
            }
            Err(error) => return Err(error),
        };
        if let Err(error) = self.write_block(u64::from(block), raw) {
            let _ = self.free_block(block);
            return Err(error);
        }
        Ok(block)
    }

    /// Say in the superblock that inodes here may own attribute blocks. A
    /// volume made before [`format`] said so gets it now, on the disk ahead of
    /// the first such block: `e2fsck` takes one on a volume that does not say
    /// so for garbage.
    fn announce_attributes(&self) -> Result<(), Ext2Error> {
        let mut raw = [0u8; 1024];
        self.read_super_raw(&mut raw)?;
        let compat = le32(&raw, SB_FEATURE_COMPAT);
        if compat & FEATURE_COMPAT_EXT_ATTR != 0 {
            return Ok(());
        }
        put32(
            &mut raw,
            SB_FEATURE_COMPAT,
            compat | FEATURE_COMPAT_EXT_ATTR,
        );
        self.write_super_raw(&raw)?;
        self.barrier()
    }

    /// Take the attribute block from an inode that is being deleted (in memory
    /// only) and return it for [`Ext2::drop_attributes`]; `0` for none.
    pub(super) fn detach_attributes(&self, inode: &mut [u8; INODE_CORE_SIZE]) -> u32 {
        let block = le32(inode, INO_FILE_ACL);
        if block != 0 {
            let sectors = self.block_size / SECTOR_SIZE as u32;
            let owned = le32(inode, INO_BLOCKS).saturating_sub(sectors);
            put32(inode, INO_BLOCKS, owned);
            put32(inode, INO_FILE_ACL, 0);
        }
        block
    }

    /// Give up one inode's hold on the attribute block `block`, whose pointer
    /// is gone. What is no attribute block is left alone, as Linux does: a
    /// damaged pointer must not free somebody else's block.
    pub(super) fn drop_attributes(&self, block: u32) -> Result<(), Ext2Error> {
        if block == 0 {
            return Ok(());
        }
        let Ok(mut raw) = self.read_attribute_block(block) else {
            return Ok(());
        };
        match block::sharers(&raw) {
            None => Ok(()),
            Some(1) => self.free_block(block),
            Some(count) => {
                block::set_sharers(&mut raw, count - 1);
                self.write_block(u64::from(block), &raw)
            }
        }
    }

    /// How many inodes hold the attribute block `block`; `None` when it is
    /// none.
    pub(super) fn attribute_sharers(&self, block: u32) -> Option<u32> {
        block::sharers(&self.read_attribute_block(block).ok()?)
    }

    /// Whether inode `ino` keeps attributes in its own second half.
    fn has_inline_attributes(&self, ino: u32) -> Result<bool, Ext2Error> {
        /// `i_extra_isize`: how much of the second half has named fields.
        const EXTRA_SIZE: usize = 0;
        let mut buf = [0u8; MAX_BLOCK_SIZE];
        let tail = self.inode_tail(ino, &mut buf)?;
        if tail.len() < 4 {
            return Ok(false);
        }
        let at = usize::from(le16(tail, EXTRA_SIZE));
        Ok(tail
            .get(at..at + 4)
            .is_some_and(|magic| le32(magic, 0) == block::MAGIC))
    }
}
