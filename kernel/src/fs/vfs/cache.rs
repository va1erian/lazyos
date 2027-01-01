//! The dentry and inode caches of the [`Vfs`] (see the module docs of `vfs.rs`
//! for what they hold and when they are invalidated), and their counters.
//! They live in the [`Table`]; a lookup that misses asks its filesystem with
//! the table released (`table.rs`).

use alloc::string::String;
use alloc::vec::Vec;

use super::table::Table;
use super::{FsError, Meta, Path, Vfs};

/// Cache counters, exposed through [`Vfs::cache_stats`] for tests and future
/// `/proc` reporting.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct CacheStats {
    /// Positive dentry lookups served from the cache.
    pub dentry_hits: u64,
    /// Lookups that had to go to the filesystem.
    pub dentry_misses: u64,
    /// Inode entries found for a cached dentry.
    pub inode_hits: u64,
    /// Inode entries that had to be re-read (miss or dropped dentry).
    pub inode_misses: u64,
    /// Number of invalidation passes (one per mutation).
    pub invalidations: u64,
    /// Entries dropped because their filesystem's cache lifetime ended.
    pub expired: u64,
    /// Mounts currently in the table.
    pub mounts: usize,
}

/// A cached directory entry: just the inode number; the metadata lives in the
/// inode cache so a path rename does not duplicate it. `expires` is the
/// filesystem's [`super::Filesystem::cache_deadline`] when it was cached.
pub(super) struct Dentry {
    pub(super) ino: u64,
    pub(super) expires: Option<u64>,
}

impl Vfs {
    /// A snapshot of the cache counters.
    #[cfg_attr(not(lazyos_tests), allow(dead_code))] // used by tests/diagnostics
    pub fn cache_stats(&self) -> CacheStats {
        self.lock().stats
    }

    /// Drop the cached metadata for `path` (and, for a directory, everything
    /// cached below it). Mutations call this internally; it is public so a
    /// filesystem that changed behind the VFS's back can be re-read (the
    /// Linux ABI table after a native write to the same volume).
    pub fn invalidate(&self, path: &str) {
        let path = Path::parse(path);
        let mut table = self.lock();
        if let Ok((mount, rel)) = table.resolve_mount(&path) {
            table.invalidate_mount_path(mount, &rel);
            table.bump(mount);
        }
    }

    /// Drop only the cached metadata of `path`'s inode, keeping its name and
    /// everything cached below it: what a change of contents or attributes
    /// made through the other mount table needs (`chmod` on a directory does
    /// not change the names inside it). Every cached name of the inode
    /// (a hard link) loses the metadata, since it is keyed by inode number;
    /// when this name is not cached but the mount caches some inode, the
    /// inode number comes from the filesystem (asked with the table
    /// released), so a change through one link is never answered stale
    /// through another.
    pub fn forget(&self, path: &str) {
        let path = Path::parse(path);
        let pin = {
            let mut table = self.lock();
            let Ok((mount, rel)) = table.resolve_mount(&path) else {
                return;
            };
            let key = table.cache_key(mount);
            // Bumped whether or not anything is cached: a lookup in flight
            // must not insert what it read before the change.
            table.bump(mount);
            if table.forget_cached(mount, &rel) {
                return;
            }
            if !table.inodes.keys().any(|(cached, _)| *cached == key) {
                return;
            }
            table.pin_at(mount, rel)
        };
        let Ok(meta) = self.call(&pin.fs, |fs| fs.stat(&pin.rel)) else {
            return;
        };
        let mut table = self.lock();
        if let Some((mount, _)) = table.same(&path, &pin) {
            let key = table.cache_key(mount);
            table.inodes.remove(&(key, meta.ino));
            table.bump(mount);
        }
    }

    /// Cache-aware metadata lookup for an absolute path. A miss asks the
    /// filesystem with the table released and caches the answer only if
    /// nothing changed meanwhile (`table.rs`).
    pub(super) fn stat_path(&self, path: &Path) -> Result<Meta, FsError> {
        let pin = {
            let mut table = self.lock();
            let (mount, rel) = table.resolve_mount(path)?;
            if let Some(meta) = table.cached(mount, &rel) {
                return Ok(meta);
            }
            table.pin_at(mount, rel)
        };
        let meta = self.call(&pin.fs, |fs| fs.stat(&pin.rel))?;
        let mut table = self.lock();
        if let Some((mount, rel)) = table.same(path, &pin) {
            if table.fresh(mount, &pin, path) {
                table.insert_cache(mount, &rel, meta);
            }
        }
        Ok(meta)
    }
}

impl Table {
    /// The cached metadata of `rel` on `mount`, counting the hit or miss; an
    /// entry whose lifetime is over goes first ([`Table::expire_key`]). One
    /// key for both: this runs for every component of every walk.
    pub(super) fn cached(&mut self, mount: usize, rel: &str) -> Option<Meta> {
        let key = self.cache_key(mount);
        let name = (key, String::from(rel));
        self.expire_key(mount, &name);
        if let Some(dentry) = self.dentry.get(&name) {
            self.stats.dentry_hits += 1;
            if let Some(meta) = self.inodes.get(&(key, dentry.ino)) {
                self.stats.inode_hits += 1;
                return Some(*meta);
            }
        } else {
            self.stats.dentry_misses += 1;
        }
        self.stats.inode_misses += 1;
        None
    }

    /// Drop the inode metadata of `rel` on `mount` when its name is cached.
    /// False when the name is not cached (its inode may still be, by another
    /// name).
    pub(super) fn forget_cached(&mut self, mount: usize, rel: &str) -> bool {
        let key = self.cache_key(mount);
        let Some(ino) = self.dentry.get(&(key, String::from(rel))).map(|d| d.ino) else {
            return false;
        };
        self.inodes.remove(&(key, ino));
        true
    }

    /// Drop the cached metadata of `rel`'s parent directory on the same
    /// mount: a name made or removed in it changed its size, times and (for
    /// a subdirectory) its link count. A directory has one name, so it is
    /// cached under that name or not at all.
    pub(super) fn forget_parent_rel(&mut self, mount: usize, rel: &str) {
        if rel.is_empty() {
            return; // the mount's root: its parent is another mount's
        }
        let parent = rel.rsplit_once('/').map_or("", |(parent, _)| parent);
        self.forget_cached(mount, parent);
    }

    /// Record a fresh metadata pair in both caches.
    pub(super) fn insert_cache(&mut self, mount: usize, rel: &str, meta: Meta) {
        let expires = self.mounts[mount].fs.cache_deadline();
        let key = self.cache_key(mount);
        if !self.bare.is_empty() {
            self.bare.remove(&(key, String::from(rel)));
        }
        self.inodes.insert((key, meta.ino), meta);
        self.dentry.insert(
            (key, String::from(rel)),
            Dentry {
                ino: meta.ino,
                expires,
            },
        );
    }

    /// Drop the cached entry `key` (on `mount`) once its lifetime is over,
    /// so the next lookup asks the filesystem again (a share another client
    /// changed).
    /// Only that name and its inode go: a cached descendant expires on its
    /// own clock, so it is believed no longer than any other entry, and a
    /// path through an ancestor that is no longer a directory still fails.
    pub(super) fn expire_key(&mut self, mount: usize, key: &(usize, String)) {
        let Some(deadline) = self.dentry.get(key).and_then(|d| d.expires) else {
            return;
        };
        if self.mounts[mount].fs.cache_now() < deadline {
            return;
        }
        if let Some(dentry) = self.dentry.remove(key) {
            self.inodes.remove(&(key.0, dentry.ino));
            self.stats.expired += 1;
        }
    }

    /// Invalidate a relative path within one mount, its inode, and any cached
    /// descendants when it names an inode that other entries still point at.
    pub(super) fn invalidate_mount_path(&mut self, mount: usize, rel: &str) {
        let mount = self.cache_key(mount);
        let ino = self
            .dentry
            .remove(&(mount, String::from(rel)))
            .map(|dentry| dentry.ino);
        if let Some(ino) = ino {
            self.inodes.remove(&(mount, ino));
            self.dentry
                .retain(|(cached_mount, _), entry| *cached_mount != mount || entry.ino != ino);
        }
        self.bare.retain(|(bare_mount, bare)| {
            let below = bare.strip_prefix(rel);
            let covered = below.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
            *bare_mount != mount || !(covered || rel.is_empty())
        });
        if !rel.is_empty() {
            let prefix = alloc::format!("{rel}/");
            let stale: Vec<(usize, String)> = self
                .dentry
                .keys()
                .filter(|(cached_mount, cached_rel)| {
                    *cached_mount == mount && cached_rel.starts_with(&prefix)
                })
                .cloned()
                .collect();
            for key in stale {
                if let Some(entry) = self.dentry.remove(&key) {
                    self.inodes.remove(&(mount, entry.ino));
                }
            }
        }
        self.stats.invalidations += 1;
    }
}
