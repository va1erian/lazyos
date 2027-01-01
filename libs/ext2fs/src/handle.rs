//! Files opened by inode: resolve a path once, then read and write the inode
//! directly (docs/performance-plan.md P5).
//!
//! A path lookup walks every directory from the root with linear scans; an
//! open descriptor that re-resolved its path on every read paid that walk per
//! call. A [`FileHandle`] names the inode instead. An inode number alone is
//! not an identity, though: once the file is deleted its inode is freed and
//! the next `create` may reuse it, and a handle that still read it would read
//! someone else's file. Every inode therefore carries a generation
//! (`i_generation`), which [`Ext2::next_generation`] advances each time the
//! inode is allocated, and a handle only answers while the inode is still a
//! linked regular file of the generation it was opened at.

use super::*;

/// A regular file opened by [`Ext2::open_file`]: its inode number and the
/// generation the inode had then.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileHandle {
    ino: u32,
    generation: u32,
}

impl FileHandle {
    /// The inode number.
    pub fn ino(&self) -> u32 {
        self.ino
    }

    /// The inode's generation when the handle was opened.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// A handle from its parts, for a host that keeps them as numbers. A
    /// forged or stale one is refused by every handle call
    /// ([`Ext2Error::NotFound`]), never misread.
    pub fn from_parts(ino: u32, generation: u32) -> FileHandle {
        FileHandle { ino, generation }
    }
}

impl Ext2 {
    /// Resolve the regular file at `path` once, for the handle calls below.
    pub fn open_file(&self, path: &str) -> Result<FileHandle, Ext2Error> {
        let _guard = self.lock.lock();
        let ino = self.resolve(path)?;
        let inode = self.read_inode(ino)?;
        if kind_from_mode(le16(&inode, INO_MODE)) != Some(FileKind::File) {
            return Err(Ext2Error::IsDir);
        }
        Ok(FileHandle {
            ino,
            generation: le32(&inode, INO_GENERATION),
        })
    }

    /// The FIFO at `path`, as a name for it that outlives this one and that no
    /// later inode of its number shares; [`Ext2Error::Invalid`] for any other
    /// node. There is nothing to read or write through it.
    pub fn open_fifo(&self, path: &str) -> Result<(FileHandle, InodeMeta), Ext2Error> {
        let _guard = self.lock.lock();
        let ino = self.resolve(path)?;
        let meta = self.meta_of(ino)?;
        if meta.kind != FileKind::Fifo {
            return Err(Ext2Error::Invalid);
        }
        let generation = le32(&self.read_inode(ino)?, INO_GENERATION);
        Ok((FileHandle { ino, generation }, meta))
    }

    /// The metadata of the FIFO behind `handle`; [`Ext2Error::NotFound`] once
    /// its last name is gone.
    pub fn stat_fifo(&self, handle: FileHandle) -> Result<InodeMeta, Ext2Error> {
        let _guard = self.lock.lock();
        let inode = self.read_inode(handle.ino)?;
        let linked = le16(&inode, INO_LINKS) != 0;
        let fifo = kind_from_mode(le16(&inode, INO_MODE)) == Some(FileKind::Fifo);
        if !linked || !fifo || le32(&inode, INO_GENERATION) != handle.generation {
            return Err(Ext2Error::NotFound);
        }
        self.meta_of(handle.ino)
    }

    /// [`Ext2::read`] through a handle.
    pub fn read_handle(
        &self,
        handle: FileHandle,
        offset: u64,
        buf: &mut [u8],
    ) -> Result<usize, Ext2Error> {
        let _guard = self.lock.lock();
        let inode = self.handle_inode(handle)?;
        self.read_data(&inode, offset, buf)
    }

    /// [`Ext2::write`] through a handle.
    pub fn write_handle(
        &self,
        handle: FileHandle,
        offset: u64,
        data: &[u8],
    ) -> Result<usize, Ext2Error> {
        let _guard = self.lock.lock();
        let inode = self.handle_inode(handle)?;
        self.write_data(handle.ino, inode, offset, data)
    }

    /// The metadata of the file behind a handle.
    pub fn handle_meta(&self, handle: FileHandle) -> Result<InodeMeta, Ext2Error> {
        let _guard = self.lock.lock();
        self.handle_inode(handle)?;
        self.meta_of(handle.ino)
    }

    /// [`Ext2::truncate`] through a handle.
    pub fn truncate_handle(&self, handle: FileHandle, size: u64) -> Result<(), Ext2Error> {
        let _guard = self.lock.lock();
        if self.read_only {
            return Err(Ext2Error::ReadOnly);
        }
        self.handle_inode(handle)?;
        self.truncate_inode(handle.ino(), size)
    }

    /// `fsync`: make the file behind `handle` durable (its data, its inode and
    /// what they depend on) without writing what other files left dirty, and
    /// without marking the volume clean (only [`Ext2::flush`] does). A write
    /// that failed earlier is reported here once, like [`Ext2::flush`].
    ///
    /// A volume with no cache or with a journal commits as a whole.
    pub fn sync_file(&self, handle: FileHandle) -> Result<(), Ext2Error> {
        self.sync_file_flushing(handle, true).map(|_| ())
    }

    /// [`Ext2::sync_file`] without its last step, the device's cache flush,
    /// which the caller then makes itself ([`BlockIo::flush`]) once it has let
    /// go of whatever serializes the volume: on a USB stick that flush is
    /// most of an `fsync`, and nothing else needs to wait for it. Until then
    /// the file's blocks have reached the device but may sit in its volatile
    /// cache. Returns whether that flush is still owed: a volume with no cache
    /// or with a journal commits (and flushes) as a whole here, as `sync_file`
    /// does, and a read-only one has nothing to flush.
    ///
    /// [`BlockIo::flush`]: crate::BlockIo::flush
    pub fn sync_file_written(&self, handle: FileHandle) -> Result<bool, Ext2Error> {
        self.sync_file_flushing(handle, false)
    }

    /// The `fsync` itself; `Ok(true)` when the device's flush was left out.
    fn sync_file_flushing(&self, handle: FileHandle, flush: bool) -> Result<bool, Ext2Error> {
        {
            let _guard = self.lock.lock();
            self.handle_inode(handle)?;
            if self.cache.is_some() && !self.journal_active() && !self.read_only {
                let synced = self.sync_owner(handle.ino, flush);
                let unreported = self.take_unreported_error();
                synced?;
                return unreported.map(|()| !flush);
            }
        }
        self.flush().map(|()| false)
    }

    /// The inode behind `handle` while it is still the file the handle
    /// opened: freed (no links), reused (another generation) or no longer a
    /// regular file is [`Ext2Error::NotFound`].
    fn handle_inode(&self, handle: FileHandle) -> Result<[u8; INODE_CORE_SIZE], Ext2Error> {
        let inode = self.read_inode(handle.ino)?;
        let linked = le16(&inode, INO_LINKS) != 0;
        let same = le32(&inode, INO_GENERATION) == handle.generation;
        let file = kind_from_mode(le16(&inode, INO_MODE)) == Some(FileKind::File);
        if linked && same && file {
            Ok(inode)
        } else {
            Err(Ext2Error::NotFound)
        }
    }

    /// The generation a freshly allocated `ino` gets: one past its previous
    /// occupant's, so no handle on that occupant matches the new file.
    pub(super) fn next_generation(&self, ino: u32) -> u32 {
        self.read_inode(ino)
            .map_or(0, |old| le32(&old, INO_GENERATION))
            .wrapping_add(1)
    }
}
