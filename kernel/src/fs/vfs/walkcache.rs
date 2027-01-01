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
#[cfg(lazyos_tests)]
use core::sync::atomic::{AtomicU64, Ordering};

use super::table::Table;
use super::{check_access, check_final, FsError, Id, Meta, Path, Vfs, EXECUTE};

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
        let pin = {
            let table = self.lock();
            if table.known_bare(&path.parts) {
                return Ok(None);
            }
            table.leads_to_mount(path).then(|| table.pin(path, false))
        };
        let error = match (self.stat_path(path), pin) {
            (Ok(meta), _) => return Ok(Some(meta)),
            (Err(FsError::NotFound), Some(pin)) => {
                let pin = pin?;
                let mut table = self.lock();
                if let Some((mount, rel)) = table.same(path, &pin) {
                    // Where names go stale by themselves, ask each time.
                    let lasting = table.mounts[mount].fs.cache_deadline().is_none();
                    if lasting && table.fresh(mount, &pin, path) {
                        let key = table.cache_key(mount);
                        table.bare.insert((key, rel.into_owned()));
                    }
                }
                return Ok(None);
            }
            (Err(error), _) => error,
        };
        Err(error)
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
