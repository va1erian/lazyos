//! The [`Filesystem`] impl over the library: path in, library call, errors and
//! metadata converted to the VFS types. Every call holds the volume's gate
//! ([`Ext2`]'s `gate`) for its whole length.

use alloc::string::String;
use alloc::vec::Vec;

use ext2fs::{AttrChange, FileHandle, FsStats, InodeMeta, Owner};

use super::{hidden, Ext2};
use crate::fs::vfs::{
    DirEntry, FileKind, Filesystem, FsError, Id, Meta, NamesLock, NodeId, SetAttr, StatFs, Times,
    XattrMode,
};

/// Bytes one library read or write moves before the next piece. Between
/// pieces the keyboard controller is drained (`input::ps2`) and, when the
/// caller may sleep, interrupts are let in (`Entered::breathe`); inside one,
/// the library pauses at its own points (between runs read, every 16 blocks
/// written). A read piece of 1 MiB lets one contiguous run become one
/// transfer of several device requests in flight at once; a write piece of
/// 256 KiB is about 0.4 ms of copying into the cache.
const READ_PIECE: usize = 1 << 20;
const WRITE_PIECE: usize = 256 * 1024;

impl Filesystem for Ext2 {
    fn name(&self) -> &'static str {
        // A volume on a device that cannot be written is mounted read-only;
        // `/proc/mounts` reports the mode from this name.
        if self.volume.is_read_only() {
            "ext2 (ro)"
        } else {
            "ext2 (rw)"
        }
    }

    fn lookup(&self, path: &str) -> Result<Meta, FsError> {
        let _gate = self.enter();
        Ok(meta(self.volume.lookup(path)?))
    }

    fn read(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let gate = self.enter();
        let mut done = 0;
        for piece in buf.chunks_mut(READ_PIECE) {
            if done > 0 {
                gate.breathe();
            }
            crate::input::ps2::service();
            let read = self.volume.read(path, offset + done as u64, piece)?;
            done += read;
            if read < piece.len() {
                break;
            }
        }
        Ok(done)
    }

    fn write(&self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        self.refuse_dead()?;
        let gate = self.enter();
        let mut done = 0;
        for piece in data.chunks(WRITE_PIECE) {
            if done > 0 {
                gate.breathe();
            }
            crate::input::ps2::service();
            let written = self.volume.write(path, offset + done as u64, piece)?;
            done += written;
            if written < piece.len() {
                break;
            }
        }
        Ok(done)
    }

    fn image_shareable(&self) -> bool {
        true
    }

    /// An inode number with its generation (`i_generation`, advanced at
    /// every allocation) is one file for the life of the volume.
    fn names(&self) -> Option<&NamesLock> {
        Some(&self.names)
    }

    fn stable_nodes(&self) -> bool {
        true
    }

    fn open_node(&self, path: &str) -> Result<Option<NodeId>, FsError> {
        let _gate = self.enter();
        let handle = self.volume.open_file(path)?;
        Ok(Some(NodeId {
            ino: u64::from(handle.ino()),
            generation: handle.generation(),
        }))
    }

    fn read_node(&self, node: NodeId, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let handle = handle_of(node)?;
        let gate = self.enter();
        let mut done = 0;
        for piece in buf.chunks_mut(READ_PIECE) {
            if done > 0 {
                gate.breathe();
            }
            crate::input::ps2::service();
            let read = self
                .volume
                .read_handle(handle, offset + done as u64, piece)?;
            done += read;
            if read < piece.len() {
                break;
            }
        }
        Ok(done)
    }

    fn write_node(&self, node: NodeId, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        self.refuse_dead()?;
        let handle = handle_of(node)?;
        let gate = self.enter();
        let mut done = 0;
        for piece in data.chunks(WRITE_PIECE) {
            if done > 0 {
                gate.breathe();
            }
            crate::input::ps2::service();
            let written = self
                .volume
                .write_handle(handle, offset + done as u64, piece)?;
            done += written;
            if written < piece.len() {
                break;
            }
        }
        Ok(done)
    }

    fn flush_page(
        &self,
        node: NodeId,
        offset: u64,
        data: &[u8],
        wait: bool,
    ) -> Option<Result<usize, FsError>> {
        let handle = match handle_of(node) {
            Ok(handle) => handle,
            Err(error) => return Some(Err(error)),
        };
        // The periodic flusher runs on the kernel task: it skips a volume
        // another task holds (`Ext2::writeback`) and writes next round. It
        // skips a provider disk's volume too: a write past the cache's dirty
        // limit, or a miss on a block it needs, would wait for the provider
        // here. The page stays dirty; the user task that commits the volume
        // writes it first (`fs::flusher::deferred_service`).
        if !wait && self.defers_writeback() {
            return None;
        }
        if let Err(error) = self.refuse_dead() {
            return Some(Err(error));
        }
        let gate = if wait {
            self.enter()
        } else {
            self.try_enter()?
        };
        let size = match self.volume.handle_meta(handle) {
            Ok(meta) => meta.size,
            Err(error) => return Some(Err(error.into())),
        };
        if offset >= size {
            return Some(Ok(0));
        }
        let data = &data[..data
            .len()
            .min(usize::try_from(size - offset).unwrap_or(usize::MAX))];
        let mut done = 0;
        for piece in data.chunks(WRITE_PIECE) {
            if done > 0 {
                gate.breathe();
            }
            match self
                .volume
                .write_handle(handle, offset + done as u64, piece)
            {
                Ok(written) => {
                    done += written;
                    if written < piece.len() {
                        break;
                    }
                }
                Err(error) => return Some(Err(error.into())),
            }
        }
        Some(Ok(done))
    }

    fn stat_node(&self, node: NodeId) -> Result<Meta, FsError> {
        let handle = handle_of(node)?;
        let _gate = self.enter();
        Ok(meta(self.volume.handle_meta(handle)?))
    }

    fn truncate(&self, path: &str, size: u64) -> Result<(), FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        Ok(self.volume.truncate(path, size)?)
    }

    fn truncate_node(&self, node: NodeId, size: u64) -> Result<(), FsError> {
        self.refuse_dead()?;
        let handle = handle_of(node)?;
        let _gate = self.enter();
        Ok(self.volume.truncate_handle(handle, size)?)
    }

    fn setattr(&self, path: &str, attr: &SetAttr) -> Result<Meta, FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        let change = AttrChange {
            mode: attr.mode,
            uid: attr.uid,
            gid: attr.gid,
            atime: attr.atime,
            mtime: attr.mtime,
            ctime: attr.ctime,
        };
        Ok(meta(self.volume.setattr(path, &change)?))
    }

    fn get_xattr(&self, path: &str, name: &str) -> Result<Vec<u8>, FsError> {
        let _gate = self.enter();
        Ok(self.volume.get_xattr(path, name)?)
    }

    fn list_xattrs(&self, path: &str) -> Result<Vec<String>, FsError> {
        let _gate = self.enter();
        Ok(self.volume.list_xattrs(path)?)
    }

    fn set_xattr(
        &self,
        path: &str,
        name: &str,
        value: &[u8],
        mode: XattrMode,
    ) -> Result<(), FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        let mode = match mode {
            XattrMode::Any => ext2fs::XattrMode::Any,
            XattrMode::Create => ext2fs::XattrMode::Create,
            XattrMode::Replace => ext2fs::XattrMode::Replace,
        };
        Ok(self.volume.set_xattr(path, name, value, mode)?)
    }

    fn remove_xattr(&self, path: &str, name: &str) -> Result<(), FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        Ok(self.volume.remove_xattr(path, name)?)
    }

    fn create(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        Ok(meta(self.volume.create(path, mode, owner_of(owner))?))
    }

    fn mkdir(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        Ok(meta(self.volume.mkdir(path, mode, owner_of(owner))?))
    }

    fn link(&self, existing: &str, new: &str, _caller: Id) -> Result<(), FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        let start = crate::arch::time::monotonic_ns();
        let linked = self.volume.link(existing, new);
        self.note_slow("link", start);
        Ok(linked?)
    }

    fn mkfifo(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        Ok(meta(self.volume.mkfifo(path, mode, owner_of(owner))?))
    }

    fn open_fifo(&self, path: &str) -> Result<(NodeId, Meta), FsError> {
        let _gate = self.enter();
        let (handle, found) = self.volume.open_fifo(path)?;
        let node = NodeId {
            ino: u64::from(handle.ino()),
            generation: handle.generation(),
        };
        Ok((node, meta(found)))
    }

    fn stat_fifo(&self, node: NodeId) -> Result<Meta, FsError> {
        let _gate = self.enter();
        Ok(meta(self.volume.stat_fifo(handle_of(node)?)?))
    }

    fn has_symlinks(&self) -> bool {
        true
    }

    fn symlink(&self, path: &str, target: &str, owner: Id) -> Result<Meta, FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        Ok(meta(self.volume.symlink(path, target, owner_of(owner))?))
    }

    fn read_link(&self, path: &str) -> Result<String, FsError> {
        let _gate = self.enter();
        if self.volume.lookup(path)?.kind != ext2fs::FileKind::Symlink {
            return Err(FsError::Invalid);
        }
        self.volume.read_link(path).map_err(|error| match error {
            // A link whose target is no path: the volume is damaged.
            ext2fs::Ext2Error::Invalid => FsError::Io,
            other => other.into(),
        })
    }

    fn unlink(&self, path: &str) -> Result<(), FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        // A parked orphan (a reserved name) is deleted inode-first so a stop
        // part-way can be resumed by the next mount's reclaim.
        let name = path.trim_matches('/').rsplit('/').next().unwrap_or("");
        let start = crate::arch::time::monotonic_ns();
        let unlinked = if hidden::is_reserved(name) {
            self.volume.unlink_parked(path)
        } else {
            self.volume.unlink(path)
        };
        self.note_slow("unlink", start);
        Ok(unlinked?)
    }

    fn rmdir(&self, path: &str) -> Result<(), FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        Ok(self.volume.rmdir(path)?)
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), FsError> {
        self.refuse_dead()?;
        let _gate = self.enter();
        Ok(self.volume.rename(from, to)?)
    }

    fn flush(&self) -> Result<(), FsError> {
        let _gate = self.enter();
        Ok(self.volume.flush()?)
    }

    /// `fsync` of one file writes that file's blocks and what they depend on,
    /// not everything every other program left dirty (`ext2fs::Ext2::sync_file`).
    ///
    /// The device's cache flush comes after the gate is released: the
    /// file's blocks are on the device by then, so the flush still makes
    /// them durable before `fsync` returns, and on a USB stick it is most of
    /// an `fsync`, which no other caller of the volume should wait for (a
    /// path syscall waits for the gate holding its mount table, #940).
    fn flush_node(&self, node: NodeId) -> Result<(), FsError> {
        let handle = handle_of(node)?;
        let start = crate::arch::time::monotonic_ns();
        {
            let _gate = self.enter();
            let owed = match self.volume.sync_file_written(handle) {
                // The file is gone (deleted while open and reclaimed): there
                // is nothing of it to write, but the caller asked for
                // durability.
                Err(ext2fs::Ext2Error::NotFound) => return Ok(self.volume.flush()?),
                other => other?,
            };
            // A journaled or uncached volume committed and flushed as a
            // whole; a read-only one has nothing to flush.
            if !owed {
                return Ok(());
            }
        }
        let written = crate::arch::time::monotonic_ns();
        let flushed = self.flush_device();
        self.note_fsync(start, written);
        flushed
    }

    fn writeback(&self, pressure: bool) -> Result<(), FsError> {
        Ext2::writeback(self, pressure)
    }

    fn writeback_deferred(&self) {
        Ext2::writeback_deferred(self)
    }

    fn statfs(&self) -> Result<StatFs, FsError> {
        let _gate = self.enter();
        let FsStats {
            magic,
            block_size,
            blocks,
            blocks_free,
            files,
            files_free,
            name_max,
        } = self.volume.statfs()?;
        Ok(StatFs {
            magic,
            block_size,
            blocks,
            blocks_free,
            files,
            files_free,
            name_max,
        })
    }

    fn readdir(&self, path: &str) -> Result<Vec<DirEntry>, FsError> {
        let _gate = self.enter();
        Ok(self
            .volume
            .readdir(path)?
            .into_iter()
            .map(|entry| DirEntry {
                name: entry.name,
                ino: entry.ino,
                kind: kind(entry.kind),
            })
            .collect())
    }
}

/// The library handle a node names; an inode number past 32 bits names
/// nothing on ext2.
fn handle_of(node: NodeId) -> Result<FileHandle, FsError> {
    let ino = u32::try_from(node.ino).map_err(|_| FsError::NotFound)?;
    Ok(FileHandle::from_parts(ino, node.generation))
}

fn owner_of(owner: Id) -> Owner {
    Owner {
        uid: owner.uid,
        gid: owner.gid,
    }
}

fn kind(kind: ext2fs::FileKind) -> FileKind {
    match kind {
        ext2fs::FileKind::File => FileKind::File,
        ext2fs::FileKind::Dir => FileKind::Dir,
        ext2fs::FileKind::Symlink => FileKind::Symlink,
        ext2fs::FileKind::Fifo => FileKind::Fifo,
    }
}

fn meta(meta: InodeMeta) -> Meta {
    Meta {
        ino: meta.ino,
        mode: meta.mode,
        uid: meta.uid,
        gid: meta.gid,
        size: meta.size,
        kind: kind(meta.kind),
        times: Times {
            atime: meta.times.atime,
            mtime: meta.times.mtime,
            ctime: meta.times.ctime,
        },
        nlink: meta.nlink,
    }
}
