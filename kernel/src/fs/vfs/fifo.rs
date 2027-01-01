//! FIFOs by path: making one, and opening its node.
//!
//! No other operation opens a FIFO: an open may wait for ever, and what reads
//! a file must not (docs/architecture/fifos.md, rule 4). What the open then
//! waits for, and the bytes, are `ipc::fifo`'s.

use alloc::sync::Arc;

use super::node::{fs_key, NodeId};
use super::{
    check_access, confine_gate, FileKind, Filesystem, FsError, Id, Meta, Path, Vfs, EXECUTE,
    S_ISVTX, WRITE,
};

/// A FIFO somebody opened: the filesystem it is on and its node there. The
/// name it was opened by may go; this stays that FIFO.
#[derive(Clone)]
pub struct FifoNode {
    fs: Arc<dyn Filesystem>,
    id: NodeId,
}

impl FifoNode {
    /// What tells this FIFO from every other one: as long as a `FifoNode` is
    /// held, its filesystem instance keeps its address, and no later inode
    /// shares its number and generation.
    pub fn key(&self) -> (usize, NodeId) {
        (fs_key(&self.fs), self.id)
    }

    /// Its metadata now; [`FsError::NotFound`] once the last name is gone.
    pub fn stat(&self) -> Result<Meta, FsError> {
        self.fs.stat_fifo(self.id)
    }
}

impl Vfs {
    /// Make a FIFO at `path`, owned by `id`, with `mode` less the umask. The
    /// rules are `mkdir`'s.
    pub fn mkfifo(&self, id: Id, path: &str, mode: u16) -> Result<Meta, FsError> {
        let path = Path::parse(path);
        if path.is_root() {
            return Err(FsError::Exists);
        }
        let ((pin, mode), _names) = self.guarded_hold(&path, |layout| {
            match self.check_path(id, &path, 0) {
                Ok(_) if self.still_in(&path, layout) => return Err(FsError::Exists),
                Ok(_) => return Ok(None),
                Err(FsError::NotFound) => {}
                Err(error) => return Err(error),
            }
            self.check_path(id, &path.parent(), WRITE | EXECUTE)?;
            let mode = mode & !self.umask() & 0o7777;
            Ok(self.pin_in(&path, layout, true)?.map(|pin| (pin, mode)))
        })?;
        let meta = self.call(&pin.fs, |fs| fs.mkfifo(&pin.rel, mode, id))?;
        self.lock().settle_insert(&path, &pin, Some(meta), true);
        Ok(meta)
    }

    /// Open the FIFO at `path` for `id`, who needs the access bits `mask` on
    /// the node that was opened and search on the way there. `may_create` says
    /// the open would have made a file (`O_CREAT`): see [`protected`].
    pub fn open_fifo(
        &self,
        id: Id,
        path: &str,
        mask: u8,
        may_create: bool,
    ) -> Result<(FifoNode, Meta), FsError> {
        let path = Path::parse(path);
        let ((pin, dir), _names) = self.guarded_hold(&path, |layout| {
            confine_gate(id, &path, crate::ipc::confine::access_of_mask(mask))?;
            let meta = self.check_path(id, &path, 0)?;
            if meta.kind != FileKind::Fifo {
                return Err(FsError::Invalid);
            }
            let dir = self.stat_path(&path.parent())?;
            Ok(self.pin_in(&path, layout, false)?.map(|pin| (pin, dir)))
        })?;
        let (node, meta) = self.call(&pin.fs, |fs| fs.open_fifo(&pin.rel))?;
        check_access(&meta, id, mask)?;
        if may_create && protected(id, &dir, &meta) {
            return Err(FsError::Access);
        }
        Ok((
            FifoNode {
                fs: pin.fs,
                id: node,
            },
            meta,
        ))
    }
}

/// `fs.protected_fifos`: in a sticky world-writable directory, an open that
/// meant to make a file does not hand its data to somebody else's FIFO.
fn protected(id: Id, dir: &Meta, fifo: &Meta) -> bool {
    let shared = dir.mode & S_ISVTX != 0 && dir.mode & 0o002 != 0;
    shared && fifo.uid != id.uid && fifo.uid != dir.uid
}
