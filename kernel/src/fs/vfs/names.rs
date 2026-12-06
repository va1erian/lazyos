//! Making and removing names: `create`, `mkdir`, `unlink`, `rmdir` and
//! `rename` on the [`Vfs`]. Each checks its permissions on the walk, pins
//! the filesystem, calls it with the table released and then brings the
//! caches up to date (`table.rs`).

use alloc::string::String;

use super::table::Pin;
use super::{check_sticky, FileKind, FsError, Id, Meta, Path, Vfs, EXECUTE, WRITE};

impl Vfs {
    /// Create a regular file, stamping `owner` and applying the umask.
    pub fn create(&self, id: Id, path: &str, mode: u16) -> Result<Meta, FsError> {
        let path = Path::parse(path);
        if path.is_root() {
            return Err(FsError::IsDir);
        }
        let ((pin, mode), _names) = self.guarded_hold(&path, |layout| {
            self.check_path(id, &path.parent(), WRITE | EXECUTE)?;
            let mode = mode & !self.umask() & 0o7777;
            Ok(self.pin_in(&path, layout, true)?.map(|pin| (pin, mode)))
        })?;
        let meta = self.call(&pin.fs, |fs| fs.create(&pin.rel, mode, id))?;
        self.lock().settle_insert(&path, &pin, Some(meta), true);
        Ok(meta)
    }

    /// Create a directory, stamping `owner` and applying the umask.
    pub fn mkdir(&self, id: Id, path: &str, mode: u16) -> Result<Meta, FsError> {
        let path = Path::parse(path);
        if path.is_root() {
            return Err(FsError::Exists);
        }
        let ((pin, mode), _names) = self.guarded_hold(&path, |layout| {
            // A name that is already there is `EEXIST` before it is a question of whether the
            // caller may write the directory above it, as on Linux: programs that make every
            // component of a path (`mkdir -p`, WebKit's `makeAllDirectories`) walk through
            // directories they may look at but not change. A caller that cannot look at the name
            // (no search permission on the way, or a confined label's gate) gets that error
            // instead, so existence is never told to someone who may not see it.
            match self.check_path(id, &path, 0) {
                // Only an answer from one layout says the name is there.
                Ok(_) if self.still_in(&path, layout) => return Err(FsError::Exists),
                Ok(_) => return Ok(None),
                Err(FsError::NotFound) => {}
                Err(error) => return Err(error),
            }
            self.check_path(id, &path.parent(), WRITE | EXECUTE)?;
            let mode = mode & !self.umask() & 0o7777;
            Ok(self.pin_in(&path, layout, true)?.map(|pin| (pin, mode)))
        })?;
        let meta = self.call(&pin.fs, |fs| fs.mkdir(&pin.rel, mode, id))?;
        self.lock().settle_insert(&path, &pin, Some(meta), true);
        Ok(meta)
    }

    /// Remove a regular file. The parent needs write permission and the sticky
    /// bit protects entries in shared directories.
    pub fn unlink(&self, id: Id, path: &str) -> Result<(), FsError> {
        let _names = self.names_exclusive(path);
        let path = Path::parse(path);
        if path.is_root() {
            return Err(FsError::Access);
        }
        let (pin, _names) = self.guarded_hold(&path, |layout| {
            self.removable(id, &path, FileKind::File, layout)
        })?;
        self.call(&pin.fs, |fs| fs.unlink(&pin.rel))?;
        self.lock().settle_drop(&path, &pin);
        Ok(())
    }

    /// Remove an empty directory. The parent needs write permission and the
    /// sticky bit protects entries in shared directories.
    pub fn rmdir(&self, id: Id, path: &str) -> Result<(), FsError> {
        let _names = self.names_exclusive(path);
        let path = Path::parse(path);
        if path.is_root() {
            return Err(FsError::Access);
        }
        let (pin, _names) = self.guarded_hold(&path, |layout| {
            self.removable(id, &path, FileKind::Dir, layout)
        })?;
        self.call(&pin.fs, |fs| fs.rmdir(&pin.rel))?;
        self.lock().settle_drop(&path, &pin);
        Ok(())
    }

    /// The checks of `unlink` (`kind` a file) and `rmdir` (a directory), and
    /// the pin of `path` once they pass in `layout`.
    fn removable(
        &self,
        id: Id,
        path: &Path,
        kind: FileKind,
        layout: u64,
    ) -> Result<Option<Pin>, FsError> {
        let dir = self.check_path(id, &path.parent(), WRITE | EXECUTE)?;
        let target = self.stat_path(path)?;
        match (kind, target.kind) {
            (FileKind::File, FileKind::Dir) => return Err(FsError::IsDir),
            (FileKind::Dir, FileKind::File) => return Err(FsError::NotDir),
            _ => {}
        }
        check_sticky(&dir, &target, id)?;
        self.pin_in(path, layout, true)
    }

    /// Rename `from` to `to` within one mount. Both parent directories need
    /// write permission and the sticky bit applies to both sides.
    pub fn rename(&self, id: Id, from: &str, to: &str) -> Result<(), FsError> {
        let _names = self.names_exclusive(to);
        let from = Path::parse(from);
        let to = Path::parse(to);
        if from.is_root() || to.is_root() {
            return Err(FsError::Access); // mount roots do not move
        }
        let (renamable, _names) =
            self.guarded_hold(&to, |layout| self.renamable(id, &from, &to, layout))?;
        let Some((pin, to_rel)) = renamable else {
            return Ok(()); // POSIX: onto itself is a no-op
        };
        self.call(&pin.fs, |fs| fs.rename(&pin.rel, &to_rel))?;
        let mut table = self.lock();
        table.settle_drop(&from, &pin);
        table.settle_drop(&to, &pin);
        Ok(())
    }

    /// The checks of `rename`, and once they pass in `layout`, the pin of
    /// `from` with `to`'s path on the same filesystem (`Some(None)`: a rename
    /// onto itself, nothing to do).
    fn renamable(
        &self,
        id: Id,
        from: &Path,
        to: &Path,
        layout: u64,
    ) -> Result<Option<Option<(Pin, String)>>, FsError> {
        let from_dir = self.check_path(id, &from.parent(), WRITE | EXECUTE)?;
        let to_dir = self.check_path(id, &to.parent(), WRITE | EXECUTE)?;
        let target = self.stat_path(from)?;
        if from.parts == to.parts {
            return Ok(Some(None));
        }
        if to.starts_with(from) {
            return Err(FsError::Invalid); // would orphan the subtree
        }
        check_sticky(&from_dir, &target, id)?;
        if let Ok(existing) = self.stat_path(to) {
            check_sticky(&to_dir, &existing, id)?;
        }
        let table = self.lock();
        if table.layout() != layout {
            return Ok(None);
        }
        let (from_mount, from_rel) = table.resolve_writable(from)?;
        let (to_mount, to_rel) = table.resolve_writable(to)?;
        if from_mount != to_mount {
            return Err(FsError::NotSupported); // no cross-mount rename yet
        }
        Ok(Some(Some((table.pin_at(from_mount, from_rel), to_rel))))
    }
}
