//! A permission walk answered from the caches alone, under one hold of the
//! table.
//!
//! [`Vfs::check_path`] looks at every ancestor of a path and at the path
//! itself. Looked up one by one, each component takes the table, resolves
//! its mount and builds its ancestor path; in a loop over files in `/tmp`
//! every one of them is cached, and that bookkeeping was most of the cost.
//! So the walk first tries the caches with the table held once and no
//! ancestor paths built. The first component not cached ends the try with
//! nothing counted, and the caller walks the ordinary way, which asks the
//! filesystems with the table released.

use alloc::string::String;
use alloc::sync::Arc;
#[cfg(lazyos_tests)]
use core::sync::atomic::{AtomicU64, Ordering};

use super::table::{Pin, Table};
use super::{check_access, check_final, Filesystem, FsError, Id, Meta, Path, Vfs, EXECUTE};

/// Walks answered from the caches alone (the suite proves the path is taken).
#[cfg(lazyos_tests)]
pub static CACHED_WALKS: AtomicU64 = AtomicU64::new(0);

impl Vfs {
    /// [`Vfs::check_path`]'s walk (after the confined label's gate) from the
    /// caches: `None` at the first component they do not hold.
    pub(super) fn walk_cached(
        &self,
        id: Id,
        path: &Path,
        mask: u8,
    ) -> Option<Result<Meta, FsError>> {
        let mut table = self.lock();
        let depth = path.parts.len();
        for end in 0..=depth {
            let parts = &path.parts[..end];
            let Some(meta) = table.peek(parts) else {
                if end < depth && table.known_bare(parts) {
                    continue;
                }
                return None;
            };
            let judged = if end < depth {
                meta.kind
                    .need_dir()
                    .and_then(|()| check_access(&meta, id, EXECUTE))
            } else {
                check_final(&meta, id, mask)
            };
            if let Err(error) = judged {
                table.count_hits(end as u64 + 1);
                #[cfg(lazyos_tests)]
                CACHED_WALKS.fetch_add(1, Ordering::Relaxed);
                return Some(Err(error));
            }
            if end == depth {
                table.count_hits(end as u64 + 1);
                #[cfg(lazyos_tests)]
                CACHED_WALKS.fetch_add(1, Ordering::Relaxed);
                return Some(Ok(meta));
            }
        }
        None
    }
}

impl Vfs {
    /// A directory on the way to somewhere, or `None` for one that only leads to
    /// a mount: it can be gone through even where the volume it would be on has
    /// none, so the root need not hold a `/dev` for `/dev/shm`. That the volume
    /// has none is remembered, or every use of a file in memory would wait for
    /// the disk.
    pub(super) fn ancestor(&self, path: &Path) -> Result<Option<Meta>, FsError> {
        let (leads, pin) = {
            let table = self.lock();
            if table.known_bare(&path.parts) {
                return Ok(None);
            }
            let leads = table.leads_to_mount(path);
            (leads, leads.then(|| table.pin(path, false).ok()).flatten())
        };
        match self.stat_path(path) {
            Err(FsError::NotFound) if leads => {}
            found => return found.map(Some),
        }
        // No pin: no volume is mounted there at all, so there is none to ask.
        if let Some(pin) = pin {
            self.lock().note_bare(path, &pin);
        }
        Ok(None)
    }

    /// [`Vfs::call`] for a change that gives something a name. A failure may come
    /// after the name was made (an error on the disk), so what was known to be
    /// missing is forgotten.
    pub(super) fn call_naming<R>(
        &self,
        pin: &Pin,
        f: impl FnOnce(&dyn Filesystem) -> Result<R, FsError>,
    ) -> Result<R, FsError> {
        let result = self.call(&pin.fs, f);
        if result.is_err() && crate::fs::coherence::may_have_changed(&result) {
            let mut table = self.lock();
            for mount in 0..table.mounts.len() {
                if Arc::ptr_eq(&table.mounts[mount].fs, &pin.fs) {
                    let key = table.cache_key(mount);
                    table.bare.retain(|(bare, _)| *bare != key);
                    table.bump(mount);
                }
            }
        }
        result
    }
}

impl Table {
    /// The mount holding the path made of `parts`: the one with the longest
    /// point that is a prefix of it.
    pub(super) fn resolve_parts(&self, parts: &[String]) -> Option<usize> {
        let mut best: Option<usize> = None;
        for (index, mount) in self.mounts.iter().enumerate() {
            let point = &mount.point.parts;
            if point.len() <= parts.len()
                && parts[..point.len()] == point[..]
                && best.is_none_or(|b| self.mounts[b].point.len() < point.len())
            {
                best = Some(index);
            }
        }
        best
    }

    /// The cached metadata of the path made of `parts`, counting nothing
    /// (an entry whose lifetime is over goes, as in [`Table::cached`]).
    pub(super) fn peek(&mut self, parts: &[String]) -> Option<Meta> {
        let mount = self.resolve_parts(parts)?;
        let rel = parts[self.mounts[mount].point.len()..].join("/");
        let key = (self.cache_key(mount), rel);
        self.expire_key(mount, &key);
        let ino = self.dentry.get(&key)?.ino;
        self.inodes.get(&(key.0, ino)).copied()
    }

    /// Whether `parts` is known to be no more than the way to a mount.
    pub(super) fn known_bare(&self, parts: &[String]) -> bool {
        if self.bare.is_empty() {
            return false;
        }
        let Some(mount) = self.resolve_parts(parts) else {
            return false;
        };
        let rel = parts[self.mounts[mount].point.len()..].join("/");
        self.bare.contains(&(self.cache_key(mount), rel))
    }

    /// Remember that `pin`'s volume has no `path`, which leads to a mount, if
    /// that still holds. Where names go stale by themselves, ask each time.
    fn note_bare(&mut self, path: &Path, pin: &Pin) {
        let Some((mount, rel)) = self.same(path, pin) else {
            return;
        };
        let lasting = self.mounts[mount].fs.cache_deadline().is_none();
        if lasting && self.leads_to_mount(path) && self.fresh(mount, pin, path) {
            let key = self.cache_key(mount);
            self.bare.insert((key, rel.into_owned()));
        }
    }

    /// Whether a filesystem is mounted somewhere below `path`.
    fn leads_to_mount(&self, path: &Path) -> bool {
        self.mounts
            .iter()
            .any(|mount| mount.point.len() > path.len() && mount.point.starts_with(path))
    }

    /// `found` components answered from both caches.
    fn count_hits(&mut self, found: u64) {
        self.stats.dentry_hits += found;
        self.stats.inode_hits += found;
    }
}
