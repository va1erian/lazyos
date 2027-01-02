//! In-memory ramfs: the writable filesystem used for `/tmp` and by the VFS
//! unit tests.
//!
//! A tree of [`Node`]s lives under one `spin::Mutex`; the root is inode 1.
//! Files keep their bytes in a `Vec<u8>`, directories keep an ordered list
//! of named entries (so `readdir` is stable). A file may have several names
//! (hard links, `links.rs`) and goes with its last one. Owner uid/gid and
//! mode bits are stamped on creation by the VFS, which is what the permission
//! checks read back, and change only through [`Filesystem::setattr`].
//!
//! Open files reach a regular file by its inode number (`nodeio.rs`), as on
//! ext2: inode numbers are never reused, so a node names one file for the
//! life of the filesystem, and a descriptor keeps its file through renames
//! and through every one of its names.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use spin::Mutex;

use super::vfs::{
    DirEntry, FileKind, Filesystem, FsError, Id, Meta, NamesLock, NodeId, SetAttr, StatFs,
    XattrMode,
};

mod capacity;
mod fifo;
mod links;
mod node;
mod nodeio;
mod slack;
mod space;
mod xattr;

use node::Node;
use space::Owners;
#[cfg(lazyos_tests)]
pub use space::Usage;

/// The root directory's inode. Inodes are allocated upward from here.
const ROOT_INO: u64 = 1;

/// Default cap on the file bytes one ramfs holds. The scratch filesystem has
/// its own, `limit.scratch_max`; this is the cap of the ramfs the kernel makes
/// for itself (the legacy `/tmp`, tests). A ramfs is backed by the kernel
/// heap, so without a cap one process could exhaust it and abort the kernel.
pub const DEFAULT_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Default cap on live nodes (files, directories and the root).
pub const DEFAULT_MAX_NODES: usize = 4096;

struct Inner {
    next_ino: u64,
    nodes: BTreeMap<u64, Node>,
    /// Sum of every node's [`Node::held`] (the heap of its contents, see
    /// `space::resize_file`, and attributes), so the overlay can enforce a byte cap
    /// without walking the tree.
    bytes: usize,
    /// Number of live nodes (including the root), for the overlay's node cap.
    live: usize,
    max_bytes: usize,
    max_nodes: usize,
    /// Per-owner usage and caps (issue #265, `space.rs`).
    owners: Owners,
}

/// An in-memory filesystem; see the module docs.
pub struct RamFs {
    inner: Mutex<Inner>,
    /// Taken exclusive by unlink, rename, rmdir and link (`openfile`).
    names: NamesLock,
}

impl RamFs {
    /// A fresh filesystem with only the root directory (`0755 root:root`) and
    /// the default caps ([`DEFAULT_MAX_BYTES`], [`DEFAULT_MAX_NODES`]).
    pub fn new() -> RamFs {
        RamFs::with_limits(DEFAULT_MAX_BYTES, DEFAULT_MAX_NODES)
    }

    /// A ramfs with explicit caps; writes and creations past them fail with
    /// [`FsError::NoSpace`]. Tests use tiny values. Each non-root owner may
    /// hold at most half of either ([`user_share`]).
    pub fn with_limits(max_bytes: usize, max_nodes: usize) -> RamFs {
        RamFs::build(max_bytes, max_nodes, 0o755)
    }

    /// The scratch filesystem behind `/transient` and `/tmp`: `limit.scratch_max`
    /// bytes (a staged `.lzp` is several MiB), the default node cap, and a
    /// sticky world-writable root (`1777`) so users keep to their own files.
    pub fn scratch() -> RamFs {
        let bytes = usize::try_from(crate::limits::scratch_max()).unwrap_or(usize::MAX);
        RamFs::build(bytes, DEFAULT_MAX_NODES, 0o1777)
    }

    /// The filesystem behind `/dev/shm`: a quarter of `limit.scratch_max`, apart from
    /// `/tmp` so that neither can fill the other, and the same sticky root.
    pub fn shared_memory() -> RamFs {
        let bytes = usize::try_from(crate::limits::shared_memory_max()).unwrap_or(usize::MAX);
        RamFs::build(bytes, DEFAULT_MAX_NODES, 0o1777)
    }

    /// Replace the per-owner caps (bytes and nodes one non-root uid may own).
    #[cfg(lazyos_tests)]
    pub fn set_user_limits(&self, max_bytes: usize, max_nodes: usize) {
        let mut inner = self.inner.lock();
        inner.owners.max_bytes = max_bytes;
        inner.owners.max_nodes = max_nodes;
    }

    fn build(max_bytes: usize, max_nodes: usize, root_mode: u16) -> RamFs {
        let mut nodes = BTreeMap::new();
        nodes.insert(ROOT_INO, Node::new(FileKind::Dir, root_mode, Id::ROOT));
        RamFs {
            names: NamesLock::new(),
            inner: Mutex::new(Inner {
                next_ino: ROOT_INO + 1,
                nodes,
                bytes: 0,
                live: 1,
                max_bytes,
                max_nodes,
                owners: Owners::new(user_share(max_bytes), user_share(max_nodes)),
            }),
        }
    }

    /// Layer accounting: `(file data bytes, live nodes)`. Used by the copy-up
    /// overlay to enforce its heap cap and by tests to prove resources return
    /// to baseline.
    pub fn usage(&self) -> (usize, usize) {
        let inner = self.inner.lock();
        (inner.bytes, inner.live)
    }

    /// Resolve a relative path to an inode, walking components from the root.
    fn resolve(inner: &Inner, path: &str) -> Result<u64, FsError> {
        let mut ino = ROOT_INO;
        for part in path.split('/').filter(|part| !part.is_empty()) {
            let node = inner.nodes.get(&ino).ok_or(FsError::NotFound)?;
            if node.kind != FileKind::Dir {
                return Err(FsError::NotDir);
            }
            ino = node
                .entry(part)
                .map(|entry| entry.ino)
                .ok_or(FsError::NotFound)?;
        }
        Ok(ino)
    }

    /// Split a path into `(parent inode, final name)`, requiring the parent to
    /// exist and be a directory. The final name must not name an existing
    /// child (`FsError::Exists` is handled by the callers).
    fn resolve_parent(inner: &Inner, path: &str) -> Result<(u64, String), FsError> {
        let path = path.trim_matches('/');
        if path.is_empty() {
            return Err(FsError::Exists); // cannot create or remove the root
        }
        let (parent, name) = match path.rsplit_once('/') {
            Some((parent, name)) => (parent, name),
            None => ("", path),
        };
        if name.is_empty() || name.len() > 255 {
            return Err(FsError::NameTooLong);
        }
        if name == "." || name == ".." {
            return Err(FsError::Invalid);
        }
        let parent_ino = Self::resolve(inner, parent)?;
        let parent_node = inner.nodes.get(&parent_ino).ok_or(FsError::NotFound)?;
        if parent_node.kind != FileKind::Dir {
            return Err(FsError::NotDir);
        }
        Ok((parent_ino, String::from(name)))
    }

    /// Find an existing child of `parent` by name.
    fn child(inner: &Inner, parent: u64, name: &str) -> Option<u64> {
        inner.nodes[&parent].entry(name).map(|entry| entry.ino)
    }

    /// The node `ino`, which the caller resolved under the `inner` lock it
    /// still holds.
    // INVARIANT: every caller got `ino` from `resolve`, `resolve_parent` or
    // `child` on this same `inner` while holding the lock, and nothing else
    // can remove a node while the lock is held, so it is always present.
    #[allow(clippy::expect_used)]
    fn node_mut(inner: &mut Inner, ino: u64) -> &mut Node {
        inner.nodes.get_mut(&ino).expect("resolved inode exists")
    }

    /// Remove and return node `ino`; same invariant as [`Self::node_mut`].
    #[allow(clippy::expect_used)] // INVARIANT: see `node_mut`
    fn take_node(inner: &mut Inner, ino: u64) -> Node {
        inner.nodes.remove(&ino).expect("resolved inode exists")
    }

    /// Whether `target` is `root` or lies anywhere below it. The traversal
    /// stack grows fallibly: a nearly full heap is `NoSpace`, not an abort.
    fn is_within(inner: &Inner, root: u64, target: u64) -> Result<bool, FsError> {
        let mut stack: Vec<u64> = Vec::new();
        stack.try_reserve(1).map_err(|_| FsError::NoSpace)?;
        stack.push(root);
        while let Some(ino) = stack.pop() {
            if ino == target {
                return Ok(true);
            }
            let children = &inner.nodes[&ino].children;
            stack
                .try_reserve(children.len())
                .map_err(|_| FsError::NoSpace)?;
            stack.extend(children.iter().map(|entry| entry.ino));
        }
        Ok(false)
    }
}

/// The share of a filesystem cap one non-root owner may hold: half, so a
/// single user can never fill a shared `/tmp` for everyone.
fn user_share(cap: usize) -> usize {
    cap / 2
}

impl Default for RamFs {
    fn default() -> Self {
        RamFs::new()
    }
}

impl Filesystem for RamFs {
    fn name(&self) -> &'static str {
        "ramfs"
    }

    fn statfs(&self) -> Result<StatFs, FsError> {
        Ok(self.capacity())
    }

    fn lookup(&self, path: &str) -> Result<Meta, FsError> {
        let inner = self.inner.lock();
        let ino = Self::resolve(&inner, path)?;
        Ok(inner.nodes[&ino].meta(ino))
    }

    fn read(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let inner = self.inner.lock();
        let ino = Self::resolve(&inner, path)?;
        Self::read_ino(&inner, ino, offset, buf)
    }

    fn write(&self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        let mut inner = self.inner.lock();
        let ino = Self::resolve(&inner, path)?;
        Self::write_ino(&mut inner, ino, offset, data)
    }

    /// Inode numbers are never reused (`nodeio.rs`).
    fn names(&self) -> Option<&NamesLock> {
        Some(&self.names)
    }

    fn stable_nodes(&self) -> bool {
        true
    }

    fn open_node(&self, path: &str) -> Result<Option<NodeId>, FsError> {
        self.open_file_node(path).map(Some)
    }

    fn read_node(&self, node: NodeId, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let inner = self.inner.lock();
        Self::read_ino(&inner, Self::file_ino(&inner, node)?, offset, buf)
    }

    fn write_node(&self, node: NodeId, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        let mut inner = self.inner.lock();
        let ino = Self::file_ino(&inner, node)?;
        Self::write_ino(&mut inner, ino, offset, data)
    }

    fn stat_node(&self, node: NodeId) -> Result<Meta, FsError> {
        let inner = self.inner.lock();
        let ino = Self::file_ino(&inner, node)?;
        Ok(inner.nodes[&ino].meta(ino))
    }

    fn truncate_node(&self, node: NodeId, size: u64) -> Result<(), FsError> {
        let mut inner = self.inner.lock();
        let ino = Self::file_ino(&inner, node)?;
        Self::truncate_ino(&mut inner, ino, size)
    }

    fn truncate(&self, path: &str, size: u64) -> Result<(), FsError> {
        let mut inner = self.inner.lock();
        let ino = Self::resolve(&inner, path)?;
        Self::truncate_ino(&mut inner, ino, size)
    }

    fn setattr(&self, path: &str, attr: &SetAttr) -> Result<Meta, FsError> {
        let mut inner = self.inner.lock();
        let ino = Self::resolve(&inner, path)?;
        // A new owner takes over the node's charge (checked before anything
        // changes, so the call stays all-or-nothing).
        if let Some(uid) = attr.uid {
            Self::move_charge(&mut inner, ino, uid)?;
        }
        let node = Self::node_mut(&mut inner, ino);
        node.set_attr(attr);
        Ok(node.meta(ino))
    }

    fn get_xattr(&self, path: &str, name: &str) -> Result<Vec<u8>, FsError> {
        self.attribute(path, name)
    }

    fn list_xattrs(&self, path: &str) -> Result<Vec<String>, FsError> {
        self.attribute_names(path)
    }

    fn set_xattr(
        &self,
        path: &str,
        name: &str,
        value: &[u8],
        mode: XattrMode,
    ) -> Result<(), FsError> {
        self.set_attribute(path, name, value, mode)
    }

    fn remove_xattr(&self, path: &str, name: &str) -> Result<(), FsError> {
        self.remove_attribute(path, name)
    }

    fn create(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError> {
        let mut inner = self.inner.lock();
        let (parent, name) = Self::resolve_parent(&inner, path)?;
        if Self::child(&inner, parent, &name).is_some() {
            return Err(FsError::Exists);
        }
        Self::check_node_room(&mut inner, owner.uid)?;
        Self::insert(&mut inner, parent, name, FileKind::File, mode, owner)
    }

    fn mkdir(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError> {
        let mut inner = self.inner.lock();
        let (parent, name) = Self::resolve_parent(&inner, path)?;
        if Self::child(&inner, parent, &name).is_some() {
            return Err(FsError::Exists);
        }
        Self::check_node_room(&mut inner, owner.uid)?;
        Self::insert(&mut inner, parent, name, FileKind::Dir, mode, owner)
    }

    fn mkfifo(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError> {
        self.make_fifo(path, mode, owner)
    }

    fn open_fifo(&self, path: &str) -> Result<(NodeId, Meta), FsError> {
        self.fifo_node(path)
    }

    fn stat_fifo(&self, node: NodeId) -> Result<Meta, FsError> {
        self.fifo_meta(node)
    }

    fn link(&self, existing: &str, new: &str, caller: Id) -> Result<(), FsError> {
        self.link_names(existing, new, caller)
    }

    fn has_symlinks(&self) -> bool {
        true
    }

    fn symlink(&self, path: &str, target: &str, owner: Id) -> Result<Meta, FsError> {
        self.make_symlink(path, target, owner)
    }

    fn read_link(&self, path: &str) -> Result<String, FsError> {
        self.link_text(path)
    }

    fn unlink(&self, path: &str) -> Result<(), FsError> {
        let mut inner = self.inner.lock();
        let (parent, name) = Self::resolve_parent(&inner, path)?;
        let ino = Self::child(&inner, parent, &name).ok_or(FsError::NotFound)?;
        if inner.nodes[&ino].kind == FileKind::Dir {
            return Err(FsError::IsDir); // directories need rmdir
        }
        Self::drop_name(&mut inner, parent, &name);
        Ok(())
    }

    fn rmdir(&self, path: &str) -> Result<(), FsError> {
        let mut inner = self.inner.lock();
        let (parent, name) = Self::resolve_parent(&inner, path)?;
        let ino = Self::child(&inner, parent, &name).ok_or(FsError::NotFound)?;
        if inner.nodes[&ino].kind != FileKind::Dir {
            return Err(FsError::NotDir);
        }
        if !inner.nodes[&ino].children.is_empty() {
            return Err(FsError::NotEmpty);
        }
        Self::drop_name(&mut inner, parent, &name);
        Ok(())
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), FsError> {
        self.rename_names(from, to)
    }

    fn readdir(&self, path: &str) -> Result<Vec<DirEntry>, FsError> {
        let inner = self.inner.lock();
        let ino = Self::resolve(&inner, path)?;
        let node = &inner.nodes[&ino];
        if node.kind != FileKind::Dir {
            return Err(FsError::NotDir);
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(node.children.len())
            .map_err(|_| FsError::NoSpace)?;
        entries.extend(node.children.iter().map(|entry| DirEntry {
            name: entry.name.clone(),
            ino: entry.ino,
            kind: inner.nodes[&entry.ino].kind,
        }));
        Ok(entries)
    }
}
