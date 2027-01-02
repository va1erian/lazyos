//! VFS core (issue #98): a mount table, path resolution, inode/dentry caches,
//! and UNIX permission checks over a small [`Filesystem`] trait.
//!
//! # Resolution semantics
//!
//! Operations are deliberately **symlink-free**: each takes a path that is just
//! a sequence of directory entries, and answers [`FsError::Loop`] for a
//! symbolic link in the way. Only [`Vfs::follow`] goes through links; a caller
//! that wants that asks it for the link-free path first
//! (`docs/architecture/symlinks.md`, rules 1 and 2). No operation may follow
//! one itself: native services count on being refused.
//!
//! [`Path`] folds `.` and `..` lexically before any lookup and clamps `..` at
//! the root, so `/..` and `/a/../..` both resolve to `/`. Kernel tasks have no
//! per-process cwd yet (`chdir` is a no-op and `getcwd` reports `/`), so a
//! relative path is rooted at `/`, exactly like the old whole-file reader did.
//!
//! Every mount is a `(mount point, Filesystem)` pair; resolution picks the
//! longest mount-point prefix, so `/tmp/notes` lands in the ramfs mounted at
//! `/tmp` while `/tmp2` stays on the root filesystem. `..` is folded *before*
//! mount lookup, so `/tmp/../hello.txt` is the root volume's file (the lexical
//! rule Linux applies once it has resolved that far).
//!
//! # Permissions
//!
//! Every entry point takes the caller [`Id`] (the kernel-stamped `uid`/`gid`
//! from [`crate::ipc::credentials`]). Directories need execute (search) on each
//! component of a path; the final node needs the access the operation implies.
//! Root (`uid 0`) bypasses the bits, matching `docs/security-model.md` section
//! 4.1 (the bypass exists only inside the kernel-init profile). The sticky bit
//! on a directory restricts `unlink`/`rename` to the entry owner, the directory
//! owner, or root. Attribute changes (`chmod`, `chown`, `utimensat`) are
//! decided by ownership rather than mode bits; `setattr.rs` has those rules.
//!
//! # Caches
//!
//! A dentry cache maps `(mount, path)` to an inode number and an inode cache
//! maps `(mount, ino)` to [`Meta`] (the mount being the first one holding the
//! same filesystem instance, so a filesystem mounted twice has one cache). Lookups hit the caches first; mutations
//! refresh or invalidate the affected paths, including cached descendants of a
//! removed or renamed directory, so a stale name or size cannot be read back.
//! [`Vfs::cache_stats`] exposes the counters so tests can see the caches work.
//!
//! # The table lock
//!
//! The mounts and the caches sit behind one lock that is never held across a
//! call into a filesystem that opted in ([`Filesystem::calls_unlocked`]): a
//! slow or hung filesystem stalls its own callers only. `table.rs` has the
//! rules (pins, generations, restarts) that keep the caches true without it.
//! On such a filesystem an operation's permission walk and its call (made by
//! path) are therefore not one step against another task's change to the
//! same names: a `chmod` lands before or after, but a rename between the two
//! can put another file under the checked name, which Linux (opening the
//! inode it checked) never does. They never were one step across the two
//! mount tables. That is why only FUSE opts in (its daemon answers for its
//! own files); ext2 needs a per-filesystem names lock held from the walk
//! through the call first (docs/architecture/filesystem.md).

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

mod attr;
mod cache;
mod data;
mod fifo;
mod filesystem;
mod flags;
mod follow;
mod link;
mod meta;
mod mountops;
mod names;
mod nameslock;
mod node;
mod open;
mod path;
mod setattr;
mod table;
mod walkcache;
mod xattr;
#[cfg(lazyos_tests)]
pub use walkcache::CACHED_WALKS;
#[cfg(lazyos_tests)]
pub mod walked;

pub use attr::{now, AttrRequest, SetAttr, Stamp, Times};
#[cfg_attr(not(lazyos_tests), allow(unused_imports))] // the suites read the counters
pub use cache::CacheStats;
pub use fifo::FifoNode;
pub use filesystem::Filesystem;
pub use flags::MountFlags;
#[cfg_attr(not(lazyos_tests), allow(unused_imports))]
// the rule and the bounds, for unit tests
pub use follow::{asks_dir, may_follow, Followed, Last, MAX_LINKS_FOLLOWED, PATH_MAX};
pub use meta::*;
pub use mountops::{flush_all, writeback};
#[cfg(lazyos_tests)]
pub use nameslock::doom_for_test;
pub use nameslock::{NamesGuard, NamesLock};
pub use node::{Node, NodeId};
pub use open::Created;
pub use path::Path;
#[cfg_attr(not(lazyos_tests), allow(unused_imports))] // the rules, for unit tests
pub use setattr::authorize;
pub use table::calls_in_flight;
pub use xattr::{without_node, Reach, XattrMode, XATTR_NAME_MAX, XATTR_VALUE_MAX};

use crate::fs::waits;
use crate::task::relax::YieldMutex;
use table::Table;

/// The filesystem root: mount table, caches, and set-once operation surface.
/// The kernel holds one global instance per ABI ([`crate::fs`]); tests build
/// their own so permission and cache cases are isolated. Every method takes
/// `&self`: the table has its own lock, held only between filesystem calls.
pub struct Vfs {
    table: YieldMutex<Table>,
    /// Which table `FS:WAIT` names when its lock is contended.
    kind: waits::Lock,
}

impl Vfs {
    /// An empty VFS with no mounts (Linux's default umask is `0o022`).
    pub fn new() -> Vfs {
        Vfs::of_kind(waits::Lock::Table)
    }

    /// [`Vfs::new`] for the Linux ABI's table (its lock waits are counted as
    /// that table's).
    pub fn new_abi() -> Vfs {
        Vfs::of_kind(waits::Lock::AbiTable)
    }

    fn of_kind(kind: waits::Lock) -> Vfs {
        Vfs {
            table: YieldMutex::named("vfs-table", Table::new()),
            kind,
        }
    }

    /// Mount `fs` at `point` under `flags`. A duplicate mount point is
    /// [`FsError::Exists`].
    pub fn mount(
        &self,
        point: &str,
        fs: Arc<dyn Filesystem>,
        flags: MountFlags,
    ) -> Result<(), FsError> {
        self.lock().mount(Path::parse(point), fs, flags)
    }

    /// Mount points in mount order, paired with the filesystem's short name.
    pub fn mounts(&self) -> Vec<(String, &'static str)> {
        self.lock()
            .mounts
            .iter()
            .map(|mount| (mount.point.to_path_string(), mount.fs.name()))
            .collect()
    }

    /// The current creation mask.
    #[cfg_attr(not(lazyos_tests), allow(dead_code))] // used by tests/diagnostics
    pub fn umask(&self) -> u16 {
        self.lock().umask
    }

    /// Replace the creation mask, returning the previous one (like `umask(2)`).
    pub fn set_umask(&self, umask: u16) -> u16 {
        let mut table = self.lock();
        let previous = table.umask;
        table.umask = umask & 0o777;
        previous
    }

    /// Metadata for `path`, checking search on every ancestor directory. The
    /// final node needs no access bit (`stat(2)` semantics).
    pub fn stat(&self, id: Id, path: &str) -> Result<Meta, FsError> {
        self.check(id, path, 0)
    }

    /// Check `mask` on `path` itself (ancestors always need search). Used by
    /// `openat` for write access and by `access(2)`.
    ///
    /// The answer comes from the walk alone, so it is given only when no
    /// mount change covering `path` landed during the walk: one that parked
    /// across an unmount and a mount at the same point would otherwise
    /// answer from the new filesystem with ancestors checked on the old.
    pub fn check(&self, id: Id, path: &str, mask: u8) -> Result<Meta, FsError> {
        let path = Path::parse(path);
        self.guarded(&path, |layout| {
            let meta = self.check_path(id, &path, mask)?;
            Ok(self.still_in(&path, layout).then_some(meta))
        })
    }

    /// Walk ancestors for search and the path itself for `mask`.
    ///
    /// A task whose label is confined (`ipc::confine`) is judged first, by
    /// the path and what `mask` asks of it, before anything about the node is
    /// looked at: a refusal never says whether a file exists.
    fn check_path(&self, id: Id, path: &Path, mask: u8) -> Result<Meta, FsError> {
        confine_gate(id, path, crate::ipc::confine::access_of_mask(mask))?;
        if let Some(walked) = self.walk_cached(id, path, mask) {
            return walked;
        }
        for ancestor in path.ancestors() {
            let Some(meta) = self.ancestor(&ancestor)? else {
                continue;
            };
            meta.kind.need_dir()?;
            check_access(&meta, id, EXECUTE)?;
        }
        let meta = self.stat_path(path)?;
        check_final(&meta, id, mask)?;
        Ok(meta)
    }
}

/// [`check_access`] on the node a path ends at. A symbolic link has no
/// permission bits to use (its mode is `0777` whatever it leads to), so asking
/// for any is a caller that meant its target.
fn check_final(meta: &Meta, id: Id, mask: u8) -> Result<(), FsError> {
    if mask != 0 && meta.kind == FileKind::Symlink {
        return Err(FsError::Loop);
    }
    check_access(meta, id, mask)
}

impl Default for Vfs {
    fn default() -> Self {
        Vfs::new()
    }
}

/// The file gate of a confined label ([`crate::ipc::confine`]): `Ok` for the
/// kernel, every unlabelled task and every label that is not confined, and
/// `EPERM` (`NotPermitted`) for a path the label's rules do not cover.
pub(crate) fn confine_gate(
    id: Id,
    path: &Path,
    access: crate::ipc::confine::Access,
) -> Result<(), FsError> {
    if !crate::ipc::confine::confined(id.label) {
        return Ok(());
    }
    crate::ipc::confine::check_path(id.label, &path.to_path_string(), access)
        .map_err(|_| FsError::NotPermitted)
}
