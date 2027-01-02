//! The [`Filesystem`] trait mounted filesystems implement.

use super::{DirEntry, FsError, Id, Meta, NodeId, SetAttr, StatFs, XattrMode};
use alloc::string::String;
use alloc::vec::Vec;

/// The filesystem implementations the VFS can mount. Methods take paths
/// relative to the filesystem's root (`""` is the root itself); the VFS checks
/// permissions and caches metadata *before* calling in, so an implementation
/// only enforces what is intrinsic to it being read-only (e.g. FAT returning
/// [`FsError::ReadOnly`]).
///
/// `lookup` resolves a path to its metadata; `stat` defaults to it, and a
/// filesystem may override `stat` if lookup is cheaper or lazier.
pub trait Filesystem: Send + Sync {
    /// Short name for diagnostics (`"ramfs"`, `"fat16 (ro)"`).
    fn name(&self) -> &'static str;

    /// Resolve `path` within this filesystem (no permission checks).
    fn lookup(&self, path: &str) -> Result<Meta, FsError>;

    /// Metadata for `path`; defaults to [`Filesystem::lookup`].
    fn stat(&self, path: &str) -> Result<Meta, FsError> {
        self.lookup(path)
    }

    /// Read up to `buf.len()` bytes at `offset`; returns the count, `0` at EOF.
    fn read(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError>;

    /// Write `data` at `offset`, extending the file; returns the count.
    fn write(&self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError>;

    /// Resolve the regular file at `path` once for the `*_node` calls below
    /// (`vfs/node.rs`). The default has no nodes: `Ok(None)`, and callers
    /// keep using the path.
    fn open_node(&self, _path: &str) -> Result<Option<NodeId>, FsError> {
        Ok(None)
    }

    /// [`Filesystem::open_node`] with the metadata of the file it reached
    /// (of the node, or by path without one); a backend whose open already
    /// answers with it (FUSE's lookup) returns that, one round trip.
    fn open_node_meta(&self, path: &str) -> Result<(Option<NodeId>, Meta), FsError> {
        let node = self.open_node(path)?;
        let meta = match node {
            Some(node) => self.stat_node(node)?,
            None => self.stat(path)?,
        };
        Ok((node, meta))
    }

    /// Whether the pages of a program image read from this filesystem may be
    /// shared between the processes running it (`process::loader`): the
    /// kernel is the only writer of the files and sees every change to them,
    /// so it can refuse a write to a running program (`ETXTBSY`) and a
    /// demand-faulted page is always the page that was loaded. A filesystem
    /// served by another party (FUSE) keeps the copy.
    fn image_shareable(&self) -> bool {
        false
    }

    /// Whether a node *is* its file: the same node never names two files
    /// (inode numbers come from this kernel's own tables, and a reused one
    /// carries a new generation), so open files may be told apart, and two
    /// names of one file found to be one, by node (`openfile`'s registry,
    /// issue #871). A user-space filesystem's daemon makes its numbers up and
    /// keeps the default: its open files are told apart by path.
    fn stable_nodes(&self) -> bool {
        false
    }

    /// Whether the mount table may be released while this filesystem is
    /// called (`vfs/table.rs`): it serializes its own calls and is already
    /// called from both mount tables and by node at once. A filesystem that
    /// keeps the default is called with its table held, as before, so a
    /// multi-step operation of its own (the overlay's copy-up) never meets
    /// another through the same table.
    fn calls_unlocked(&self) -> bool {
        false
    }

    /// This instance's names lock (`vfs/nameslock.rs`): needed by a
    /// filesystem called without the table and by one with stable nodes.
    fn names(&self) -> Option<&super::NamesLock> {
        None
    }

    /// [`Filesystem::read`] by node. A node whose file is gone (deleted, or
    /// its inode reused) is [`FsError::NotFound`].
    fn read_node(&self, _node: NodeId, _offset: u64, _buf: &mut [u8]) -> Result<usize, FsError> {
        Err(FsError::NotSupported)
    }

    /// [`Filesystem::write`] by node.
    fn write_node(&self, _node: NodeId, _offset: u64, _data: &[u8]) -> Result<usize, FsError> {
        Err(FsError::NotSupported)
    }

    /// Write back one page of a mapped file: `data` at `offset`, cut at the
    /// file's size *as it is when the write happens* (a truncate that landed
    /// meanwhile is not undone). `wait` false is the periodic flusher's
    /// call, which must never park on a busy volume: `None` means "busy, or
    /// not something to do without waiting", and the page stays dirty. The
    /// default waits for nothing and so answers `None` to the flusher, and
    /// for `wait` composes [`Filesystem::stat_node`] and
    /// [`Filesystem::write_node`].
    fn flush_page(
        &self,
        node: NodeId,
        offset: u64,
        data: &[u8],
        wait: bool,
    ) -> Option<Result<usize, FsError>> {
        if !wait {
            return None;
        }
        Some(self.stat_node(node).and_then(|meta| {
            if offset >= meta.size {
                return Ok(0);
            }
            let keep = data
                .len()
                .min(usize::try_from(meta.size - offset).unwrap_or(usize::MAX));
            self.write_node(node, offset, &data[..keep])
        }))
    }

    /// Metadata by node.
    fn stat_node(&self, _node: NodeId) -> Result<Meta, FsError> {
        Err(FsError::NotSupported)
    }

    /// [`Filesystem::truncate`] by node. The default answers
    /// [`FsError::NotSupported`].
    fn truncate_node(&self, _node: NodeId, _size: u64) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }

    /// Truncate (or zero-extend) a regular file to `size` bytes. Backends that
    /// do not implement it answer [`FsError::NotSupported`].
    fn truncate(&self, _path: &str, _size: u64) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }

    /// Apply an attribute change (`chmod`, `chown`, `utimensat`) and return the
    /// node's metadata afterwards. `attr` is already authorized by the VFS;
    /// the backend applies every selected field or, on failure, none. The
    /// default answers [`FsError::NotSupported`]; FAT answers
    /// [`FsError::ReadOnly`], and ext2, ramfs and the overlay implement it.
    fn setattr(&self, _path: &str, _attr: &SetAttr) -> Result<Meta, FsError> {
        Err(FsError::NotSupported)
    }

    /// The value of the extended attribute `name` of the node at `path`
    /// ([`FsError::NoAttribute`] without one). The VFS has decided that the
    /// caller may have it (`vfs/xattr.rs`), here and below. The default is a
    /// filesystem that keeps none.
    fn get_xattr(&self, path: &str, name: &str) -> Result<Vec<u8>, FsError> {
        let _ = (path, name);
        Err(FsError::NotSupported)
    }

    /// The names of the node's extended attributes, every namespace's.
    fn list_xattrs(&self, path: &str) -> Result<Vec<String>, FsError> {
        let _ = path;
        Ok(Vec::new())
    }

    /// Give the node the extended attribute `name`, moving its `ctime`; on
    /// failure its attributes are as they were.
    fn set_xattr(
        &self,
        path: &str,
        name: &str,
        value: &[u8],
        mode: XattrMode,
    ) -> Result<(), FsError> {
        let _ = (path, name, value, mode);
        Err(FsError::NotSupported)
    }

    /// Take the extended attribute `name` from the node.
    fn remove_xattr(&self, path: &str, name: &str) -> Result<(), FsError> {
        let _ = (path, name);
        Err(FsError::NotSupported)
    }

    /// Create a regular file with `mode` (already masked by the umask).
    fn create(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError>;

    /// Create a directory with `mode` (already masked by the umask).
    fn mkdir(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError>;

    /// Give the regular file at `existing` the further name `new` (a hard
    /// link), charging what the name costs to `caller` where the backend
    /// keeps per-owner accounts (ramfs). The VFS has checked both paths, that
    /// `existing` is not a directory and that both lie on this mount. The
    /// default is a filesystem that cannot hold links: `EPERM`, as Linux
    /// answers for one (FAT, the overlay, a user-space filesystem).
    fn link(&self, existing: &str, new: &str, caller: Id) -> Result<(), FsError> {
        let _ = (existing, new, caller);
        Err(FsError::NotPermitted)
    }

    /// Create a FIFO with `mode` (already masked by the umask). The default is
    /// a filesystem that cannot hold one: `EPERM`, as Linux.
    fn mkfifo(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError> {
        let _ = (path, mode, owner);
        Err(FsError::NotPermitted)
    }

    /// The node of the FIFO at `path` and its metadata, read together;
    /// [`FsError::Invalid`] when it is not one.
    fn open_fifo(&self, path: &str) -> Result<(NodeId, Meta), FsError> {
        let _ = path;
        Err(FsError::Invalid)
    }

    /// The metadata of the FIFO `node`; [`FsError::NotFound`] once its last
    /// name is gone.
    fn stat_fifo(&self, node: NodeId) -> Result<Meta, FsError> {
        let _ = node;
        Err(FsError::NotFound)
    }

    /// Whether this filesystem can hold symbolic links; a path on one that
    /// cannot is resolved without asking it about each component.
    fn has_symlinks(&self) -> bool {
        false
    }

    /// Create a symbolic link at `path` holding `target`, mode `0777`. The
    /// default is a filesystem that cannot hold one: `EPERM`, as Linux.
    fn symlink(&self, path: &str, target: &str, owner: Id) -> Result<Meta, FsError> {
        let _ = (path, target, owner);
        Err(FsError::NotPermitted)
    }

    /// The target of the symbolic link at `path`; [`FsError::Invalid`] when
    /// it is not one, [`FsError::Io`] when what is stored is no path.
    fn read_link(&self, path: &str) -> Result<String, FsError> {
        let _ = path;
        Err(FsError::Invalid)
    }

    /// Remove one name of a regular file; the file goes with its last name.
    fn unlink(&self, path: &str) -> Result<(), FsError>;

    /// Remove an empty directory. The default answers
    /// [`FsError::NotSupported`]; the read-only FAT driver overrides it with
    /// [`FsError::ReadOnly`], and ramfs/overlay implement it.
    fn rmdir(&self, _path: &str) -> Result<(), FsError> {
        Err(FsError::NotSupported)
    }

    /// Rename/move a node within this filesystem.
    fn rename(&self, from: &str, to: &str) -> Result<(), FsError>;

    /// Flush this filesystem's pending writes to stable storage.
    ///
    /// The default is a no-op for in-memory backends (ramfs, the overlay);
    /// ext2 writes its block cache back, flushes the device and marks the
    /// volume clean. `confd`'s passthrough
    /// `fsync` reaches this through [`Vfs::flush`].
    fn flush(&self) -> Result<(), FsError> {
        Ok(())
    }

    /// Make one regular file durable (`fsync` of a descriptor). A backend
    /// that can do it without writing everything else overrides this; the
    /// default flushes the whole filesystem. An override does not mark a volume clean.
    fn flush_node(&self, node: NodeId) -> Result<(), FsError> {
        let _ = node;
        self.flush()
    }

    /// Write cached dirty data back without `flush`'s durability point (the
    /// volume is not marked clean): the periodic flusher, `fs/flusher.rs`.
    /// With `pressure`, also give back clean cached memory. The default has
    /// nothing cached.
    fn writeback(&self, pressure: bool) -> Result<(), FsError> {
        let _ = pressure;
        Ok(())
    }

    /// The writeback the kernel task leaves to user tasks (a volume on a
    /// provider disk, `fs/ext2/deferred.rs`), run at a syscall's end if due.
    /// The default has none.
    fn writeback_deferred(&self) {}

    /// Capacity and free space (`statfs(2)`). Backends with nothing sensible to
    /// report keep the default [`FsError::NotSupported`].
    fn statfs(&self) -> Result<StatFs, FsError> {
        Err(FsError::NotSupported)
    }

    /// List a directory's entries (without `.`/`..`, which the ABI layer adds).
    fn readdir(&self, path: &str) -> Result<Vec<DirEntry>, FsError>;

    /// Until which tick (of [`Filesystem::cache_now`]) the VFS may believe
    /// metadata it looks up now. `None`, the default, keeps it until a change
    /// made through the VFS invalidates it: right for a filesystem only this
    /// kernel changes. A user-space filesystem serving a network share,
    /// which other clients change, answers a short lifetime
    /// (docs/smb-plan.md §3.1).
    fn cache_deadline(&self) -> Option<u64> {
        None
    }

    /// The clock [`Filesystem::cache_deadline`] counts in.
    fn cache_now(&self) -> u64 {
        crate::task::ticks()
    }
}
