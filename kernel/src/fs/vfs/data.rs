//! Reading and writing by path, and listing a directory: the [`Vfs`]
//! operations on a node's contents. Each walks its path for permission, pins
//! the filesystem and calls it with the table released (`table.rs`).

use alloc::vec::Vec;

use super::table::Pin;
use super::{DirEntry, FileKind, Filesystem, FsError, Id, Meta, Path, Vfs, READ, WRITE};

impl Vfs {
    /// Read a whole file (`offset`-based reads use [`Vfs::read`]).
    pub fn read_file(&self, id: Id, path: &str) -> Result<Vec<u8>, FsError> {
        let path = Path::parse(path);
        let ((meta, pin), _names) = self.guarded_hold(&path, |layout| {
            self.open_for(id, &path, READ, layout, false)
        })?;
        self.call(&pin.fs, |fs| read_whole(fs, &pin.rel, meta.size))
    }

    /// Read up to `buf.len()` bytes from `path` at `offset`.
    pub fn read(&self, id: Id, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let path = Path::parse(path);
        let ((_, pin), _names) = self.guarded_hold(&path, |layout| {
            self.open_for(id, &path, READ, layout, false)
        })?;
        self.call(&pin.fs, |fs| fs.read(&pin.rel, offset, buf))
    }

    /// Write `data` to `path` at `offset`, refreshing the cached size.
    pub fn write(&self, id: Id, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        let path = Path::parse(path);
        let ((_, pin), _names) = self.guarded_hold(&path, |layout| {
            self.open_for(id, &path, WRITE, layout, true)
        })?;
        let (written, updated) = self.call(&pin.fs, |fs| {
            let written = fs.write(&pin.rel, offset, data);
            (written, fs.stat(&pin.rel).ok())
        });
        let written = written?;
        self.lock().settle_insert(&path, &pin, updated, false);
        Ok(written)
    }

    /// Truncate a regular file to `size` bytes, refreshing the cached size.
    pub fn truncate(&self, id: Id, path: &str, size: u64) -> Result<(), FsError> {
        let path = Path::parse(path);
        let ((_, pin), _names) = self.guarded_hold(&path, |layout| {
            self.open_for(id, &path, WRITE, layout, true)
        })?;
        let (truncated, updated) = self.call(&pin.fs, |fs| {
            let truncated = fs.truncate(&pin.rel, size);
            (truncated, fs.stat(&pin.rel).ok())
        });
        truncated?;
        self.lock().settle_insert(&path, &pin, updated, false);
        Ok(())
    }

    /// List a directory's entries (`.`/`..` are the ABI layer's job).
    pub fn readdir(&self, id: Id, path: &str) -> Result<Vec<DirEntry>, FsError> {
        let path = Path::parse(path);
        let (pin, _names) = self.guarded_hold(&path, |layout| {
            let meta = self.check_path(id, &path, READ)?;
            if meta.kind != FileKind::Dir {
                return Err(FsError::NotDir);
            }
            self.pin_in(&path, layout, false)
        })?;
        let mut entries = self.call(&pin.fs, |fs| fs.readdir(&pin.rel))?;
        self.append_mount_points(&path, &mut entries);
        Ok(entries)
    }

    /// Check `mask` on the regular file at `path` and pin it, in `layout`.
    fn open_for(
        &self,
        id: Id,
        path: &Path,
        mask: u8,
        layout: u64,
        writable: bool,
    ) -> Result<Option<(Meta, Pin)>, FsError> {
        let meta = self.check_path(id, path, mask)?;
        if meta.kind != FileKind::File {
            return Err(FsError::IsDir);
        }
        Ok(self.pin_in(path, layout, writable)?.map(|pin| (meta, pin)))
    }

    /// Add every mount point directly below `dir` that the backend did not
    /// list itself (a mount point need not exist as a directory underneath).
    /// Each is looked at with the table released: a hung filesystem mounted
    /// there stalls this listing only.
    fn append_mount_points(&self, dir: &Path, entries: &mut Vec<DirEntry>) {
        let points: Vec<Path> = self
            .lock()
            .mounts
            .iter()
            .filter(|mount| mount.point.len() == dir.len() + 1 && mount.point.starts_with(dir))
            .map(|mount| mount.point.clone())
            .collect();
        for point in points {
            let name = &point.parts[dir.len()];
            if entries.iter().any(|entry| &entry.name == name) {
                continue;
            }
            let ino = self.stat_path(&point).map_or(0, |meta| meta.ino);
            entries.push(DirEntry {
                name: name.clone(),
                ino,
                kind: FileKind::Dir,
            });
        }
    }
}

/// One call for the whole file: a filesystem that has to walk a chain (FAT)
/// reads sequentially instead of re-seeking per chunk. If it returns short,
/// keep reading at the new EOF until the size is met.
fn read_whole(fs: &dyn Filesystem, rel: &str, size: u64) -> Result<Vec<u8>, FsError> {
    let mut data = crate::fs::fallible::zeroed(size)?;
    let mut filled = fs.read(rel, 0, &mut data)?;
    let mut chunk = [0u8; 4096];
    while (filled as u64) < size {
        let read = fs.read(rel, filled as u64, &mut chunk)?;
        if read == 0 {
            break;
        }
        let room = data.len() - filled;
        let copy = read.min(room);
        data[filled..filled + copy].copy_from_slice(&chunk[..copy]);
        filled += copy;
        if read > room {
            data.extend_from_slice(&chunk[room..read]);
            filled += read - room;
        }
    }
    data.truncate(filled);
    Ok(data)
}
