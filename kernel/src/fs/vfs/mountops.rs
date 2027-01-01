//! Whole-mount operations on the [`Vfs`]: durability, capacity, and which mount
//! a path lands on. Split from `vfs.rs` because none of them touch a node, only
//! the filesystem that holds it, and to keep that file under the size limit.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::table::{InFlight, Table};
use super::{Filesystem, FsError, Id, MountFlags, Path, StatFs, Vfs};

/// A flush resolved under the mount table's lock and run after it is
/// released ([`Vfs::flush_target`]): the filesystem outlives the table lock
/// because the target holds it.
pub struct FlushTarget {
    fs: Arc<dyn Filesystem>,
    rel: String,
    /// The whole filesystem, not just the file at `rel` (`syncfs`, `sync`).
    whole: bool,
}

impl FlushTarget {
    /// Run the flush. A regular file is flushed on its own where its backend
    /// can; a directory, or a backend with no nodes, flushes the filesystem.
    pub fn run(self) -> Result<(), FsError> {
        let _in_flight = InFlight::enter();
        if self.whole {
            return self.fs.flush();
        }
        match self.fs.open_node(&self.rel) {
            Ok(Some(node)) => self.fs.flush_node(node),
            _ => self.fs.flush(),
        }
    }
}

/// Flush `filesystems` one after the other; one failing does not stop the
/// rest, and the first error is reported ([`Vfs::sync_all`] without the lock).
pub fn flush_all(filesystems: Vec<Arc<dyn Filesystem>>) -> Result<(), FsError> {
    let _in_flight = InFlight::enter();
    let mut first = Ok(());
    for fs in filesystems {
        if let Err(error) = fs.flush() {
            first = first.and(Err(error));
        }
    }
    first
}

impl Vfs {
    /// Flush the filesystem holding `path` to stable storage (`fsync(2)`).
    ///
    /// The path must resolve (search permission on every ancestor, as with any
    /// other VFS call) but needs no read or write bit: flushing is not reading
    /// or writing the file's data.
    #[cfg_attr(not(lazyos_tests), allow(dead_code))] // the suites' fsync; the kernel uses `flush_target`
    pub fn flush(&self, id: Id, path: &str) -> Result<(), FsError> {
        let path = Path::parse(path);
        let (pin, _names) = self.guarded_hold(&path, |layout| {
            self.check_path(id, &path, 0)?;
            self.pin_in(&path, layout, false)
        })?;
        self.call(&pin.fs, |fs| fs.flush())
    }

    /// Resolve the flush of `path` ([`Vfs::flush`]'s checks) without running
    /// it: a flush writes to the device, and the caller runs it when it holds
    /// nothing else. `whole` flushes the filesystem (`syncfs`); otherwise the
    /// file alone, where the backend can ([`Filesystem::flush_node`]).
    pub fn flush_target(&self, id: Id, path: &str, whole: bool) -> Result<FlushTarget, FsError> {
        let path = Path::parse(path);
        let pin = self.guarded(&path, |layout| {
            self.check_path(id, &path, 0)?;
            self.pin_in(&path, layout, false)
        })?;
        Ok(FlushTarget {
            fs: pin.fs,
            rel: pin.rel,
            whole,
        })
    }

    /// The mounted filesystems, for a flush after the lock is released.
    pub fn filesystems(&self) -> Vec<Arc<dyn Filesystem>> {
        filesystems_of(&self.lock())
    }

    /// [`Vfs::filesystems`], unless another task holds the table right now
    /// (the flusher, which never waits).
    pub fn try_filesystems(&self) -> Option<Vec<Arc<dyn Filesystem>>> {
        self.try_lock().map(|table| filesystems_of(&table))
    }

    /// Flush every mounted filesystem (`sync(2)`, and the shutdown path).
    /// One filesystem failing does not stop the rest from being flushed; the
    /// first error is reported.
    pub fn sync_all(&self) -> Result<(), FsError> {
        flush_all(self.filesystems())
    }

    /// Write back every mount's cached dirty data without marking anything
    /// clean (the periodic flusher). Like [`Vfs::sync_all`], one failure does
    /// not stop the rest; the first is reported.
    #[cfg_attr(not(lazyos_tests), allow(dead_code))] // the suites; the flusher uses `writeback`
    pub fn writeback_all(&self, pressure: bool) -> Result<(), FsError> {
        writeback(self.filesystems(), pressure)
    }

    /// Capacity of the filesystem holding `path` (`statfs(2)`). Like
    /// [`Vfs::flush`], the path only has to resolve.
    pub fn statfs(&self, id: Id, path: &str) -> Result<StatFs, FsError> {
        let path = Path::parse(path);
        let (pin, _names) = self.guarded_hold(&path, |layout| {
            self.check_path(id, &path, 0)?;
            self.pin_in(&path, layout, false)
        })?;
        self.call(&pin.fs, |fs| fs.statfs())
    }

    /// The flags of the mount holding `path`, judged lexically like
    /// [`Vfs::mount_point`]. A path no mount covers has no restrictions.
    pub fn mount_flags(&self, path: &str) -> MountFlags {
        let table = self.lock();
        table.resolve_mount(&Path::parse(path)).map_or_else(
            |_| MountFlags::default(),
            |(mount, _)| table.mounts[mount].flags,
        )
    }

    /// Remove the mount at exactly `point` (a user-space filesystem going
    /// away, `fs::fuse`). A mount with another mount below it, or whose
    /// filesystem is mounted at another point too, is [`FsError::Invalid`];
    /// no mount there is [`FsError::NotFound`].
    ///
    /// The caches key on mount indices, which shift, so they are dropped
    /// whole: unmounting is rare, and a cold cache only costs lookups.
    /// A call already made into the filesystem, and every open node, keeps it
    /// alive and keeps failing or working as it decides; the table only
    /// forgets the path (`table.rs`, "Unmounting a busy mount").
    pub fn unmount(&self, point: &str) -> Result<(), FsError> {
        unmount_in(&mut self.lock(), point)
    }

    /// [`Vfs::unmount`], unless another task holds the table right now.
    pub fn try_unmount(&self, point: &str) -> Option<Result<(), FsError>> {
        self.try_lock()
            .map(|mut table| unmount_in(&mut table, point))
    }

    /// The mount point of the mount holding `path`, judged lexically (the
    /// longest mount point that is a prefix of it).
    pub fn mount_point(&self, path: &str) -> Option<String> {
        let table = self.lock();
        let (mount, _) = table.resolve_mount(&Path::parse(path)).ok()?;
        Some(table.mounts[mount].point.to_path_string())
    }

    /// `path` as it is named at the first mount of the filesystem holding it:
    /// `/tmp/x` is `/transient/x` while one ramfs is mounted at both points.
    /// Anything keyed by path text (the open-file registry) uses this form, so
    /// two names of one file are one key. It assumes the two mount points have
    /// the same mounts below them (true for the one alias in use, `/tmp` and
    /// `/transient`; a mount under one name only would be misnamed).
    pub fn canonical_path(&self, path: &str) -> String {
        let path = Path::parse(path);
        let table = self.lock();
        let Ok((mount, rel)) = table.resolve_mount(&path) else {
            return path.to_path_string();
        };
        let base = table.mounts[table.cache_key(mount)].point.to_path_string();
        match (base.as_str(), rel.is_empty()) {
            (_, true) => base,
            ("/", false) => alloc::format!("/{rel}"),
            (_, false) => alloc::format!("{base}/{rel}"),
        }
    }

    /// Whether a filesystem is mounted somewhere below `path`. Such a directory
    /// can be gone through even where the volume it would be on has none: the
    /// root need not hold a `/dev` for `/dev/shm`.
    pub(super) fn leads_to_mount(&self, path: &Path) -> bool {
        self.lock()
            .mounts
            .iter()
            .any(|mount| mount.point.len() > path.len() && mount.point.starts_with(path))
    }

    /// The short name of the filesystem holding `path` (`"ext2 (rw)"`, ...).
    pub fn mount_fs_name(&self, path: &str) -> Option<&'static str> {
        let table = self.lock();
        let (mount, _) = table.resolve_mount(&Path::parse(path)).ok()?;
        Some(table.mounts[mount].fs.name())
    }
}

/// Write back `filesystems` ([`Vfs::writeback_all`] without the lock).
pub fn writeback(filesystems: Vec<Arc<dyn Filesystem>>, pressure: bool) -> Result<(), FsError> {
    let _in_flight = InFlight::enter();
    let mut first = Ok(());
    for fs in filesystems {
        if let Err(error) = fs.writeback(pressure) {
            first = first.and(Err(error));
        }
    }
    first
}

fn filesystems_of(table: &Table) -> Vec<Arc<dyn Filesystem>> {
    table
        .mounts
        .iter()
        .map(|mount| Arc::clone(&mount.fs))
        .collect()
}

/// [`Vfs::unmount`] on a held table.
fn unmount_in(table: &mut Table, point: &str) -> Result<(), FsError> {
    let point = Path::parse(point);
    let index = table
        .mounts
        .iter()
        .position(|mount| mount.point == point)
        .ok_or(FsError::NotFound)?;
    let nested = table
        .mounts
        .iter()
        .any(|mount| mount.point.len() > point.len() && mount.point.starts_with(&point));
    if nested || point.is_root() {
        return Err(FsError::Invalid);
    }
    // A filesystem also mounted elsewhere stays: the open-file registry
    // names its files by the first mount point (`canonical_path`), and
    // taking that name away would orphan every registered file.
    let fs = &table.mounts[index].fs;
    if table
        .mounts
        .iter()
        .enumerate()
        .any(|(other, mount)| other != index && Arc::ptr_eq(&mount.fs, fs))
    {
        return Err(FsError::Invalid);
    }
    table.remove_mount(index);
    Ok(())
}
