//! Opening a file for a caller, checked on the file the open reached.
//!
//! A permission walk and the open that follows it are two steps by name. A
//! rename between them (a second thread of the caller, in a writable shared
//! directory) could put another user's file under the checked name, and the
//! open would hand it over. So the walk checks only the way there (search on
//! every ancestor, a confined label's gate), and the file's own bits are
//! checked on the node the backend opened, with its metadata read from that
//! node, both under the names lock (`nameslock.rs`).
//!
//! An `O_CREAT` open of a file it has just made skips that check (the file is
//! the creator's whatever its mode): [`Created`] says which file that was, by
//! filesystem instance and node (its inode number and generation), so a file
//! renamed over the new name in between is checked like any other, and so is
//! a later file that reused the number.

use super::node::{fs_key, Node, NodeId};
use super::{
    check_access, confine_gate, FileKind, FsError, Id, Meta, NamesGuard, Path, Vfs, EXECUTE, WRITE,
};

/// The file a create made: its filesystem instance and its node (for a
/// backend without nodes, its inode number alone).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Created {
    fs: usize,
    ino: u64,
    node: Option<NodeId>,
}

impl Vfs {
    /// [`Vfs::create`], also saying which file it made: the node is opened
    /// in the same call, under the same names hold, so it is the new file.
    pub fn create_identified(
        &self,
        id: Id,
        path: &str,
        mode: u16,
    ) -> Result<(Meta, Created), FsError> {
        self.create_file(id, path, mode, true)
    }

    /// Create a regular file; when `identify`, open its node too (a FUSE
    /// round trip, so only an `O_CREAT` open asks for it).
    pub(super) fn create_file(
        &self,
        id: Id,
        path: &str,
        mode: u16,
        identify: bool,
    ) -> Result<(Meta, Created), FsError> {
        let path = Path::parse(path);
        if path.is_root() {
            return Err(FsError::IsDir);
        }
        let ((pin, mode), _names) = self.guarded_hold(&path, |layout| {
            self.check_path(id, &path.parent(), WRITE | EXECUTE)?;
            let mode = mode & !self.umask() & 0o7777;
            Ok(self.pin_in(&path, layout, true)?.map(|pin| (pin, mode)))
        })?;
        let (meta, node) = self.call(&pin.fs, |fs| {
            let meta = fs.create(&pin.rel, mode, id)?;
            let node = identify.then(|| fs.open_node(&pin.rel).ok().flatten());
            Ok::<_, FsError>((meta, node.flatten()))
        })?;
        self.lock().settle_insert(&path, &pin, Some(meta), true);
        let fs = fs_key(&pin.fs);
        let ino = meta.ino;
        Ok((meta, Created { fs, ino, node }))
    }

    /// Open the regular file at `path` for `id`, who needs the access bits
    /// `mask` to the file opened, unless it is `created`. The node is `None`
    /// when its backend has no nodes. The names of the filesystem opened
    /// stay held, shared, for the caller to register the file under
    /// (`openfile`): no unlink decides it is not open meanwhile.
    pub fn open_node_as(
        &self,
        id: Id,
        path: &str,
        mask: u8,
        created: Option<Created>,
    ) -> Result<(Option<Node>, Option<NamesGuard>), FsError> {
        let path = Path::parse(path);
        let (pin, names) = self.guarded_hold(&path, |layout| {
            confine_gate(id, &path, crate::ipc::confine::access_of_mask(mask))?;
            let meta = self.check_path(id, &path, 0)?;
            if meta.kind != FileKind::File {
                return Err(FsError::IsDir);
            }
            self.pin_in(&path, layout, false)
        })?;
        let (opened, meta) = self.call(&pin.fs, |fs| fs.open_node_meta(&pin.rel))?;
        if meta.kind != FileKind::File {
            return Err(FsError::IsDir);
        }
        let fs = fs_key(&pin.fs);
        let made = created.is_some_and(|made| {
            made.fs == fs
                && match (made.node, opened) {
                    (Some(was), Some(is)) => was == is,
                    (None, None) => made.ino == meta.ino,
                    _ => false,
                }
        });
        if !made {
            check_access(&meta, id, mask)?;
        }
        let writable = !pin.flags.ro;
        Ok((opened.map(|id| Node::new(pin.fs, id, writable)), names))
    }
}
