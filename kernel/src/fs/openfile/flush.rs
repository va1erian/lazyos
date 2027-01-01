//! Making an open file durable, and the room on its filesystem.

use super::OpenFile;
use crate::fs::vfs::{FsError, Id, StatFs};
use crate::mem::PAGE_SIZE;

impl OpenFile {
    /// Flush the filesystem this file lives on (`fsync`). Through a node, this
    /// does not depend on the path still naming the file.
    pub fn flush(&self) -> Result<(), FsError> {
        // Stores through a shared mapping are the file's data too.
        self.writeback(0, u64::MAX / PAGE_SIZE)?;
        match &self.inode.node {
            Some(node) => node.flush(),
            None => self
                .inode
                .named(|path| crate::fs::abi_flush(Id::ROOT, path, false)),
        }
    }

    /// Flush the whole filesystem this file lives on (`syncfs`).
    pub fn flush_fs(&self) -> Result<(), FsError> {
        self.writeback(0, u64::MAX / PAGE_SIZE)?;
        match &self.inode.node {
            Some(node) => node.flush_fs(),
            None => crate::fs::abi_flush(Id::ROOT, &self.inode.name()?, true),
        }
    }

    pub fn statfs(&self) -> Result<StatFs, FsError> {
        match &self.inode.node {
            Some(node) => node.statfs(),
            None => crate::fs::abi_statfs(Id::ROOT, &self.inode.name()?),
        }
    }
}
