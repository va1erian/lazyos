//! The mount table and the rule that keeps it free while filesystems work.
//!
//! [`Table`] is everything a [`Vfs`] knows by itself: the mounts, the dentry
//! and inode caches, the umask. It sits behind one lock, and that lock is
//! held only for what the table alone answers. A filesystem call is made
//! after it is released ([`Vfs::call`]): resolve the path and pin the
//! filesystem under the lock ([`Pin`], an `Arc` of the filesystem and a
//! [`Token`] of the cache's state), let go, call, then take the lock again to
//! bring the caches up to date. So a filesystem that stalls (a hung FUSE
//! daemon, a USB stick mid-commit) stalls only its own callers; every other
//! mount keeps answering. A filesystem that has not opted in
//! ([`Filesystem::calls_unlocked`]) is called with the table held, as all of
//! them were before.
//!
//! # Keeping the caches true without the lock
//!
//! While the lock is released another task may change what a call is about
//! to report, so what it learned may be stale by the time it is back:
//!
//! * every filesystem instance in a table has a generation, bumped by every
//!   change of its cached state that a mutation makes (invalidation, a
//!   mutation's own result, [`Vfs::refresh`], [`Vfs::forget`]);
//! * the table has a layout number, bumped by every mount and unmount;
//! * a lookup or mutation records both ([`Token`]) before its call, and
//!   inserts what it learned only when neither moved. A mutation that finds
//!   them moved drops its path instead. A mutation's fs call completes
//!   before its bump, so a lookup that started earlier can never insert
//!   what it read before the change.
//!
//! Indices into the mount list are never carried across an unlock: a caller
//! coming back re-resolves its path and checks it still lands on the same
//! filesystem instance (`Arc::ptr_eq`).
//!
//! # Unmounting a busy mount
//!
//! An unmount takes the mount out of the table at once (lazily, like Linux's
//! `MNT_DETACH`): a call already pinned keeps its `Arc` and finishes against
//! the filesystem, which decides what a call on a departed mount does (a
//! FUSE mount fails it, `fuse::provider_gone`). The filesystem is dropped
//! with its last pin. [`calls_in_flight`] counts the pins being called, so a
//! test can see none leaked.

use alloc::borrow::Cow;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::String;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::cache::{CacheStats, Dentry};
use super::{Filesystem, FsError, Meta, MountFlags, NamesGuard, Path, Vfs};
use crate::fs::waits;
use crate::task::relax::YieldGuard;

/// One mount: a normalized mount point plus the filesystem behind it.
pub(super) struct Mount {
    pub(super) point: Path,
    pub(super) fs: Arc<dyn Filesystem>,
    pub(super) flags: MountFlags,
    /// The cache generation of this filesystem instance in this table (kept
    /// on its first mount, [`Table::cache_key`]).
    gen: u64,
}

/// What a [`Vfs`] holds under its lock.
pub(super) struct Table {
    pub(super) mounts: alloc::vec::Vec<Mount>,
    /// `(mount index, relative path)` -> inode number.
    pub(super) dentry: BTreeMap<(usize, String), Dentry>,
    /// `(mount index, inode number)` -> metadata.
    pub(super) inodes: BTreeMap<(usize, u64), Meta>,
    /// `(mount index, relative path)` of directories that only lead to a mount:
    /// the filesystem was asked and has none (`Vfs::ancestor`). A name that is
    /// made or moved there ends it, as it does a [`Dentry`].
    pub(super) bare: BTreeSet<(usize, String)>,
    pub(super) stats: CacheStats,
    /// Creation mask; see [`Vfs::set_umask`].
    pub(super) umask: u16,
    /// Bumped by every mount and unmount.
    layout: u64,
    /// The last few mount and unmount points with the layout each made: an
    /// operation restarts only for a change covering its own path, so churn
    /// on one mount never costs another's callers `EIO` ([`Table::moved`]).
    changes: VecDeque<(u64, Path)>,
}

/// How many mount changes [`Table::changes`] remembers; an operation that
/// saw more go by restarts.
const CHANGES_KEPT: usize = 32;

/// The state of a table's cache for one filesystem when a call began.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Token {
    layout: u64,
    gen: u64,
}

/// A filesystem resolved under the table lock, to be called after it.
pub(super) struct Pin {
    pub(super) fs: Arc<dyn Filesystem>,
    /// The path within that filesystem.
    pub(super) rel: String,
    pub(super) flags: MountFlags,
    token: Token,
}

/// Filesystem calls made through any [`Vfs`] right now (see the module docs).
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// How many filesystem calls are being made through a mount table right now,
/// in every table. Non-zero while a task waits inside one: a block
/// provider's own file call then gets `EAGAIN` rather than risk waiting for
/// the very request it has to serve (`process::fsops`, issue #704).
pub fn calls_in_flight() -> usize {
    IN_FLIGHT.load(Ordering::Acquire)
}

/// One call in [`calls_in_flight`], for as long as it lives (any `?` path
/// included).
pub(super) struct InFlight;

impl InFlight {
    pub(super) fn enter() -> InFlight {
        IN_FLIGHT.fetch_add(1, Ordering::AcqRel);
        InFlight
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
    }
}

/// How many times an operation is restarted because a mount or unmount
/// landed while it walked its path, before it gives up with `EIO`.
const MAX_RESTARTS: usize = 64;

impl Table {
    pub(super) fn new() -> Table {
        Table {
            mounts: alloc::vec::Vec::new(),
            dentry: BTreeMap::new(),
            inodes: BTreeMap::new(),
            bare: BTreeSet::new(),
            stats: CacheStats::default(),
            umask: 0o022,
            layout: 0,
            changes: VecDeque::new(),
        }
    }

    /// Add a mount; a duplicate mount point is [`FsError::Exists`].
    pub(super) fn mount(
        &mut self,
        point: Path,
        fs: Arc<dyn Filesystem>,
        flags: MountFlags,
    ) -> Result<(), FsError> {
        if self.mounts.iter().any(|mount| mount.point == point) {
            return Err(FsError::Exists);
        }
        self.note_change(point.clone());
        self.mounts.push(Mount {
            point,
            fs,
            flags,
            gen: 0,
        });
        self.stats.mounts = self.mounts.len();
        Ok(())
    }

    /// Remove mount `index` and drop the caches (indices shift).
    pub(super) fn remove_mount(&mut self, index: usize) {
        let gone = self.mounts.remove(index);
        self.note_change(gone.point);
        self.dentry.clear();
        self.inodes.clear();
        self.stats.mounts = self.mounts.len();
        self.stats.invalidations += 1;
    }

    /// The layout number (see the module docs).
    pub(super) fn layout(&self) -> u64 {
        self.layout
    }

    fn note_change(&mut self, point: Path) {
        self.layout += 1;
        if self.changes.len() == CHANGES_KEPT {
            self.changes.pop_front();
        }
        self.changes.push_back((self.layout, point));
        self.bare.clear();
    }

    /// Whether a mount or unmount since layout `since` covers `path` (its
    /// point is `path` or an ancestor), or more changed than are remembered.
    /// A change elsewhere leaves `path`'s walk, mount and caches as they
    /// were.
    pub(super) fn moved(&self, path: &Path, since: u64) -> bool {
        if self.layout == since {
            return false;
        }
        let remembered = self.changes.front().is_some_and(|(at, _)| *at <= since + 1);
        !remembered
            || self
                .changes
                .iter()
                .any(|(at, point)| *at > since && path.starts_with(point))
    }

    /// The index of the first mount of the filesystem instance mount `mount`
    /// holds: its own for the first, the earlier one for a filesystem mounted
    /// at two points (`/tmp` and `/transient` are one ramfs). That is the key
    /// of its cached names and inodes, since the two names are one set of
    /// files; keyed by `mount` itself, a `chmod 600 /tmp/x` left
    /// `/transient/x` cached as 0644 (audit H6). Derived each time, not
    /// stored: an unmount shifts the indices and a stored one would go stale.
    pub(super) fn cache_key(&self, mount: usize) -> usize {
        let fs = &self.mounts[mount].fs;
        self.mounts
            .iter()
            .position(|other| Arc::ptr_eq(&other.fs, fs))
            .unwrap_or(mount)
    }

    /// Resolve a path to `(mount index, path within that filesystem)`, picking
    /// the longest matching mount point.
    pub(super) fn resolve_mount(&self, path: &Path) -> Result<(usize, String), FsError> {
        let index = self.resolve_index(path)?;
        let rel = path.parts[self.mounts[index].point.len()..].join("/");
        Ok((index, rel))
    }

    /// The mount holding `path`, without building its relative path.
    pub(super) fn resolve_index(&self, path: &Path) -> Result<usize, FsError> {
        self.resolve_parts(&path.parts).ok_or(FsError::NotFound)
    }

    /// [`Table::resolve_mount`] for an operation that mutates: a read-only
    /// mount refuses before its filesystem is called.
    pub(super) fn resolve_writable(&self, path: &Path) -> Result<(usize, String), FsError> {
        let (index, rel) = self.resolve_mount(path)?;
        if self.mounts[index].flags.ro {
            return Err(FsError::ReadOnly);
        }
        Ok((index, rel))
    }

    fn token(&self, mount: usize) -> Token {
        Token {
            layout: self.layout,
            gen: self.mounts[self.cache_key(mount)].gen,
        }
    }

    /// A change of mount `mount`'s cached state was made: anything a call
    /// learned before it may be stale.
    pub(super) fn bump(&mut self, mount: usize) {
        let key = self.cache_key(mount);
        self.mounts[key].gen += 1;
    }

    /// A pin of `rel` on mount `mount`, as of now.
    pub(super) fn pin_at(&self, mount: usize, rel: String) -> Pin {
        Pin {
            fs: Arc::clone(&self.mounts[mount].fs),
            rel,
            flags: self.mounts[mount].flags,
            token: self.token(mount),
        }
    }

    /// Resolve and pin `path` (refusing a read-only mount when `writable`).
    pub(super) fn pin(&self, path: &Path, writable: bool) -> Result<Pin, FsError> {
        let (mount, rel) = if writable {
            self.resolve_writable(path)?
        } else {
            self.resolve_mount(path)?
        };
        Ok(self.pin_at(mount, rel))
    }

    /// Where `path` lands now, if that is still `pin`'s filesystem: `(mount
    /// index, relative path)`. `None` when another mount covers it now, whose
    /// caches nothing the pin learned can touch.
    /// The relative path is the pin's when it names the same components (the
    /// common case, no allocation), else built afresh: a rename or link
    /// settles its destination through the source's pin, and a second mount
    /// of the same filesystem deeper on the path has another relative path.
    pub(super) fn same<'p>(&self, path: &Path, pin: &'p Pin) -> Option<(usize, Cow<'p, str>)> {
        let mount = self.resolve_index(path).ok()?;
        if !Arc::ptr_eq(&self.mounts[mount].fs, &pin.fs) {
            return None;
        }
        let parts = &path.parts[self.mounts[mount].point.len()..];
        let same = if pin.rel.is_empty() {
            parts.is_empty()
        } else {
            pin.rel.split('/').eq(parts.iter().map(String::as_str))
        };
        if same {
            return Some((mount, Cow::Borrowed(pin.rel.as_str())));
        }
        Some((mount, Cow::Owned(parts.join("/"))))
    }

    /// Whether nothing moved on mount `mount` (holding `path`) since `pin`
    /// was taken.
    pub(super) fn fresh(&self, mount: usize, pin: &Pin, path: &Path) -> bool {
        let now = self.token(mount);
        now.gen == pin.token.gen && !self.moved(path, pin.token.layout)
    }

    /// After a mutation of `path` through `pin` that produced `meta`: record
    /// it if nothing moved meanwhile, else drop the name; with `parent` (a
    /// name was made) its parent's metadata goes too. The generation moves.
    pub(super) fn settle_insert(
        &mut self,
        path: &Path,
        pin: &Pin,
        meta: Option<Meta>,
        parent: bool,
    ) {
        let Some((mount, rel)) = self.same(path, pin) else {
            return;
        };
        match meta {
            Some(meta) if self.fresh(mount, pin, path) => self.insert_cache(mount, &rel, meta),
            _ => self.invalidate_mount_path(mount, &rel),
        }
        if parent {
            self.forget_parent_rel(mount, &rel);
        }
        self.bump(mount);
    }

    /// After a mutation that removed or replaced `path` through `pin`: drop
    /// the name, everything cached below it and its parent's metadata.
    pub(super) fn settle_drop(&mut self, path: &Path, pin: &Pin) {
        let Some((mount, rel)) = self.same(path, pin) else {
            return;
        };
        self.invalidate_mount_path(mount, &rel);
        self.forget_parent_rel(mount, &rel);
        self.bump(mount);
    }
}

impl Vfs {
    /// Take the table (counted by `FS:WAIT` when contended).
    pub(super) fn lock(&self) -> YieldGuard<'_, Table> {
        waits::lock(self.kind, &self.table)
    }

    /// The table, unless another task holds it right now.
    pub(super) fn try_lock(&self) -> Option<YieldGuard<'_, Table>> {
        self.table.try_lock()
    }

    /// Call `fs`, counted in [`calls_in_flight`]: without the table lock
    /// when it opted in, else with it held, as every call used to be.
    pub(super) fn call<R>(
        &self,
        fs: &Arc<dyn Filesystem>,
        f: impl FnOnce(&dyn Filesystem) -> R,
    ) -> R {
        let _in_flight = InFlight::enter();
        if fs.calls_unlocked() {
            f(&**fs)
        } else {
            let _held = self.lock();
            f(&**fs)
        }
    }

    /// Pin `path` if no mount change covering it came since `layout`
    /// (`None`: restart, see [`Vfs::guarded`]). A walk that checked
    /// permissions in one layout and called a filesystem mounted since would
    /// act on a node it never checked.
    pub(super) fn pin_in(
        &self,
        path: &Path,
        layout: u64,
        writable: bool,
    ) -> Result<Option<Pin>, FsError> {
        let table = self.lock();
        if table.moved(path, layout) {
            return Ok(None);
        }
        table.pin(path, writable).map(Some)
    }

    /// Whether a walk of `path` begun in `layout` still stands (no mount
    /// change covering it since): an answer from the walk alone (`stat`,
    /// `access`) is given only then.
    pub(super) fn still_in(&self, path: &Path, layout: u64) -> bool {
        !self.lock().moved(path, layout)
    }

    /// Run `op` until it completes in one layout: it gets the layout it
    /// started in and answers `Ok(None)` when [`Vfs::pin_in`] found a mount
    /// change covering its path, which restarts it. Each try holds the names
    /// of the filesystem `path` lands on shared (`nameslock.rs`): no rename
    /// or unlink on it comes between the walk and the call, whether the call
    /// is made with the table released or not. Taken before the table, never
    /// under it; a try whose path moved to another filesystem restarts and
    /// takes that one's.
    pub(super) fn guarded<T>(
        &self,
        path: &Path,
        op: impl FnMut(u64) -> Result<Option<T>, FsError>,
    ) -> Result<T, FsError> {
        self.guarded_hold(path, op).map(|(done, _names)| done)
    }

    /// [`Vfs::guarded`] for an operation whose call comes after `op` (`op`
    /// pins, the caller calls): the names stay held, shared, until the
    /// caller drops the hold returned with `op`'s answer, after its call and
    /// its settle.
    pub(super) fn guarded_hold<T>(
        &self,
        path: &Path,
        op: impl FnMut(u64) -> Result<Option<T>, FsError>,
    ) -> Result<(T, Option<NamesGuard>), FsError> {
        self.guarded_names(path, false, op)
    }

    /// [`Vfs::guarded_hold`] for a name change (`unlink`, `rmdir`, `rename`,
    /// `link`): each try holds the names of the filesystem it lands on
    /// exclusive, so the instance held is always the one pinned. A task that
    /// decided about open files under another instance's lock
    /// (`openfile::names_lock`, before a mount change put another filesystem
    /// at this path) fails with [`FsError::Io`], as a call pinned on a
    /// departed mount does (`nameslock.rs`, one instance at a time).
    pub(super) fn guarded_change<T>(
        &self,
        path: &Path,
        op: impl FnMut(u64) -> Result<Option<T>, FsError>,
    ) -> Result<(T, Option<NamesGuard>), FsError> {
        self.guarded_names(path, true, op)
    }

    fn guarded_names<T>(
        &self,
        path: &Path,
        exclusive: bool,
        mut op: impl FnMut(u64) -> Result<Option<T>, FsError>,
    ) -> Result<(T, Option<NamesGuard>), FsError> {
        for _ in 0..MAX_RESTARTS {
            let (fs, layout) = {
                let table = self.lock();
                let fs = table
                    .resolve_index(path)
                    .ok()
                    .map(|mount| Arc::clone(&table.mounts[mount].fs));
                (fs, table.layout())
            };
            let names = match fs {
                Some(fs) if exclusive => NamesGuard::exclusive(fs)?,
                Some(fs) => NamesGuard::shared(fs)?,
                None => None,
            };
            if let Some(done) = op(layout)? {
                #[cfg(lazyos_tests)]
                if !exclusive {
                    super::walked::walked();
                }
                return Ok((done, names));
            }
        }
        Err(FsError::Io)
    }

    /// Whether a task holds the table right now (the suite's check that a
    /// filesystem is called without it).
    #[cfg(lazyos_tests)]
    pub fn table_locked_for_test(&self) -> bool {
        self.table.is_locked()
    }

    /// Run `f` with the table held and a call counted in flight, as a task
    /// waiting for a block provider inside a filesystem used to (the
    /// provider tests).
    #[cfg(lazyos_tests)]
    pub fn hold<T>(&self, f: impl FnOnce() -> T) -> T {
        let _in_flight = InFlight::enter();
        let _held = self.lock();
        f()
    }
}
