//! FIFOs in a ramfs: a node with no contents (docs/architecture/fifos.md).

use super::RamFs;
use crate::fs::vfs::{FileKind, FsError, Id, Meta, NodeId};

impl RamFs {
    pub(super) fn make_fifo(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError> {
        let mut inner = self.inner.lock();
        let (parent, name) = Self::resolve_parent(&inner, path)?;
        if Self::child(&inner, parent, &name).is_some() {
            return Err(FsError::Exists);
        }
        Self::check_node_room(&mut inner, owner.uid)?;
        Self::insert(&mut inner, parent, name, FileKind::Fifo, mode, owner)
    }

    pub(super) fn fifo_node(&self, path: &str) -> Result<(NodeId, Meta), FsError> {
        let inner = self.inner.lock();
        let ino = Self::resolve(&inner, path)?;
        let node = &inner.nodes[&ino];
        if node.kind != FileKind::Fifo {
            return Err(FsError::Invalid);
        }
        // Numbers are never reused (`nodeio.rs`): one generation is enough.
        Ok((NodeId { ino, generation: 0 }, node.meta(ino)))
    }

    pub(super) fn fifo_meta(&self, node: NodeId) -> Result<Meta, FsError> {
        let inner = self.inner.lock();
        match inner.nodes.get(&node.ino) {
            Some(found) if node.generation == 0 && found.kind == FileKind::Fifo => {
                Ok(found.meta(node.ino))
            }
            _ => Err(FsError::NotFound),
        }
    }
}
