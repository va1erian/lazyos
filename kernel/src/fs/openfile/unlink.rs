//! Taking a name away from an open file: `unlink`, and a `rename` over it.
//!
//! A file losing its *last* name while open is parked under a hidden
//! `.unlinked-<n>` name until its last close (the parent module's docs). A
//! file that keeps another name (a hard link, issue #871) is not: only the
//! name goes, the file goes on under its other names, and its link count
//! says so (`st_nlink` 1 afterwards, which is what WebKit's blob cache reads
//! to tell an unreferenced blob).
//!
//! Whether a file has another name is decided and acted on under the names
//! lock of the filesystem holding it (`vfs/nameslock.rs`), held exclusive by
//! every `unlink`, `rename`, `rmdir` and `link` ([`names_lock`]): two
//! unlinks of a file's two names racing would otherwise each see the other
//! name and both remove theirs, freeing a file that is still open. Every
//! checked operation holds it shared from its walk through its call, and an
//! open holds it shared until its file is registered (`Vfs::open_node_as`), so
//! neither meets a name change halfway. Each filesystem instance has its own, so a stalled
//! volume's unlink never holds up another's.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use super::{canonical, forget_name, try_find, Inode};
use crate::fs::vfs::{FsError, Id, NamesGuard};
use crate::task::relax::YieldMutex;

/// Closed unlinked files whose hidden name could not be removed yet (the
/// closing task held another instance's names, or a user-space filesystem
/// refused a task being killed); the next removal tries them again. Held as
/// the file, not its name: an `rmdir` may move a parked file before its
/// removal takes the lock (`rmdir.rs`), and the file knows its name now.
static PENDING: YieldMutex<Vec<Arc<Inode>>> = YieldMutex::named("orphan-reaps", Vec::new());

/// Source of unique hidden names; never reused within a boot.
static NEXT_ORPHAN: AtomicU64 = AtomicU64::new(1);

/// Hold the names of the filesystem holding `path` exclusive for the length
/// of one name change; `None` for a filesystem without a names lock or a
/// path no mount holds. Taken before either mount table's lock, never inside
/// one, and never two at once. The path is looked up in the Linux ABI table,
/// native callers' too: like [`canonical`], this assumes both tables mount
/// the same instances at the same points (the configured layout), or a
/// native and a Linux unlink of one file could take different locks.
pub(in crate::fs) fn names_lock(path: &str) -> Result<Option<NamesGuard>, FsError> {
    crate::fs::nodes::abi_fs_arc(path).map_or(Ok(None), NamesGuard::exclusive)
}

/// [`names_lock`] for a native name change: the native table's instance,
/// the one its `Vfs` call pins, so the two never disagree while a mount
/// change has reached one table and not yet the other.
pub(in crate::fs) fn native_names_lock(path: &str) -> Result<Option<NamesGuard>, FsError> {
    crate::fs::nodes::native_fs_arc(path).map_or(Ok(None), NamesGuard::exclusive)
}

/// Hold the names of the filesystem holding `path` shared: an open holds it until its file is in
/// the registry, so an unlink deciding whether the file is open never runs
/// between the two.
pub(in crate::fs) fn names_shared(path: &str) -> Result<Option<NamesGuard>, FsError> {
    crate::fs::nodes::abi_fs_arc(path).map_or(Ok(None), NamesGuard::shared)
}

/// [`names_shared`] for a native change, until the watchers are told of it.
/// `None` also where the two tables have different instances at `path`: the
/// change looks at the Linux ABI table too, which could not wait for the names
/// there while it holds others.
pub(in crate::fs) fn native_names_shared(path: &str) -> Result<Option<NamesGuard>, FsError> {
    if !crate::fs::nodes::tables_agree(path) {
        return Ok(None);
    }
    names_shared(path)
}

/// `dir/.unlinked-<n>` beside `path`, so the caller's rights to unlink `path`
/// are exactly the rights the hidden rename needs.
pub(super) fn hidden_name(path: &str) -> String {
    let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let n = NEXT_ORPHAN.fetch_add(1, Ordering::Relaxed);
    alloc::format!("{dir}/{}{n}", crate::fs::hidden::PREFIX)
}

/// Where [`orphan`] left a file.
pub(super) enum Parked {
    /// Under this hidden name, still open: its last close removes it.
    Open(String),
    /// Under this hidden name, but its last description closed while the
    /// caller decided (`try_find` found it open), before the flag said it
    /// was parked: that close removed nothing, so the caller settles it.
    Closed(String),
}

/// Take the name `path`, the last one of the open `inode`, away without
/// freeing the file: move it to a hidden entry.
pub(super) fn orphan(id: Id, inode: &Inode, path: &str) -> Result<Parked, FsError> {
    let from = canonical(path);
    let hidden = hidden_name(&from);
    #[cfg(lazyos_tests)]
    before_orphan();
    crate::fs::abi_rename_raw(id, &from, &hidden)?;
    inode.moved(&from, hidden.clone());
    // A last close decrements, then looks at the flag (`OpenFile::drop`);
    // this sets the flag, then looks at the count. One of the two sees the
    // other (both sequentially consistent), so the name is never forgotten;
    // when both do, the second removal finds it gone.
    inode.orphan.store(true, Ordering::SeqCst);
    if inode.descriptions.load(Ordering::SeqCst) == 0 {
        return Ok(Parked::Closed(hidden));
    }
    Ok(Parked::Open(hidden))
}

/// [`orphan`] for an unlink: a file that closed meanwhile is removed now.
pub(super) fn orphan_or_remove(id: Id, inode: &Arc<Inode>, path: &str) -> Result<(), FsError> {
    let parked = orphan(id, inode, path)?;
    let (Parked::Open(hidden) | Parked::Closed(hidden)) = &parked;
    crate::fs::watch::parked(path, hidden);
    if let Parked::Closed(hidden) = &parked {
        if !removed(crate::fs::abi_unlink_raw(Id::ROOT, hidden)) {
            queue(Arc::clone(inode));
        }
    }
    Ok(())
}

/// Whether an unlink of a hidden name settled it: gone, or already gone. An
/// `Io` (a user-space filesystem refusing a task being killed, a failing
/// disk) leaves the name for a later removal.
fn removed(result: Result<(), FsError>) -> bool {
    !matches!(result, Err(FsError::Io))
}

/// Leave the closed `inode`'s hidden name to the next removal.
fn queue(inode: Arc<Inode>) {
    PENDING.lock().push(inode);
}

/// Remove the hidden name of `inode`, an unlinked file whose last description
/// closed, under the names of its filesystem, as any name change. A task
/// being killed still waits for the lock: the name must go. One whose hold
/// is refused, or whose removal fails with `Io`, leaves it to the next
/// removal (and tries those left before).
pub(super) fn reap(inode: Arc<Inode>) {
    let mut files = core::mem::take(&mut *PENDING.lock());
    files.push(inode);
    files.retain(|inode| !remove_hidden(inode));
    if !files.is_empty() {
        PENDING.lock().append(&mut files);
    }
}

/// Try the removals [`reap`] left again (`sync`, which holds no names): a
/// queued name otherwise waits for the next unlinked file's last close.
pub fn reap_pending() {
    let mut files = core::mem::take(&mut *PENDING.lock());
    if files.is_empty() {
        return;
    }
    files.retain(|inode| !remove_hidden(inode));
    if !files.is_empty() {
        PENDING.lock().append(&mut files);
    }
}

/// [`reap`] of one file: true when its hidden name is settled. The name is
/// read again under the lock: an `rmdir` holding these names may have moved
/// the file to its mount's root (or back) while this waited, and a mount
/// change may have put the new name on another instance, whose lock this
/// then takes instead. A file no longer parked is settled: a failed rename
/// gave it its name back.
fn remove_hidden(inode: &Inode) -> bool {
    loop {
        let path = inode.path();
        if path.is_empty() {
            return true;
        }
        let fs = crate::fs::nodes::abi_fs_arc(&path);
        let Ok(_names) = fs.clone().map_or(Ok(None), NamesGuard::exclusive_to_end) else {
            return false;
        };
        // A rename that parked the file and then failed put it back under
        // its name while this waited (`Displaced::settle`, under these
        // names): it is a named file again, not this removal's.
        if !inode.orphan.load(Ordering::SeqCst) {
            return true;
        }
        let now = inode.path();
        if now != path && !one_instance(fs, crate::fs::nodes::abi_fs_arc(&now)) {
            continue;
        }
        if now.is_empty() {
            return true;
        }
        return removed(crate::fs::abi_unlink_raw(Id::ROOT, &now));
    }
}

/// Whether `a` and `b` are one filesystem instance (both none counts).
fn one_instance(
    a: Option<Arc<dyn crate::fs::vfs::Filesystem>>,
    b: Option<Arc<dyn crate::fs::vfs::Filesystem>>,
) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => core::ptr::addr_eq(Arc::as_ptr(&a), Arc::as_ptr(&b)),
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// Hidden names waiting for a removal (the suite).
#[cfg(lazyos_tests)]
pub fn pending_reaps() -> usize {
    PENDING.lock().len()
}

/// Run between an unlink's or rename's decision that a file is open and its
/// parking, where a last close may land (the suite).
#[cfg(lazyos_tests)]
pub static BEFORE_ORPHAN: YieldMutex<Option<fn()>> = YieldMutex::named("before-orphan", None);

/// Run after a rename parked the open file it replaces, before the rename
/// itself, with its names held (the suite).
#[cfg(lazyos_tests)]
pub static AFTER_DISPLACE: YieldMutex<Option<fn()>> = YieldMutex::named("after-displace", None);

#[cfg(lazyos_tests)]
fn after_displace() {
    let hook = *AFTER_DISPLACE.lock();
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(lazyos_tests)]
fn before_orphan() {
    let hook = *BEFORE_ORPHAN.lock();
    if let Some(hook) = hook {
        hook();
    }
}

/// `unlink` of `path` (the caller holds [`names_lock`]). An open file is
/// handled here and `true` returned: its last name is parked, another name
/// is removed outright. `false` when the file is not open: the caller
/// deletes the name itself.
pub(in crate::fs) fn unlink_open(id: Id, path: &str) -> Result<bool, FsError> {
    let Some(inode) = try_find(path)? else {
        return Ok(false);
    };
    if inode.links() > 1 {
        crate::fs::abi_unlink_raw(id, path)?;
        forget_name(path);
        return Ok(true);
    }
    orphan_or_remove(id, &inode, path).map(|()| true)
}

/// A file a `rename` replaced or is about to replace.
pub(in crate::fs) struct Displaced {
    inode: Arc<Inode>,
    /// Where the file was parked, when the name was its last one.
    parked: Option<String>,
    /// The name the rename takes, in canonical form.
    original: String,
    /// `from` and `to` are two names of this one file: the rename is a no-op.
    same_file: bool,
}

impl Displaced {
    /// The rename was between two names of one file, a no-op: nothing to
    /// settle and no name to follow.
    pub(in crate::fs) fn same_file(&self) -> bool {
        self.same_file
    }

    /// The rename ended (`renamed` says how). A parked file goes back under
    /// its name when the rename failed; a file that kept another name loses
    /// this one when it succeeded.
    pub(in crate::fs) fn settle(self, renamed: bool) {
        if self.same_file {
            return;
        }
        match (self.parked, renamed) {
            (Some(hidden), false) => {
                if crate::fs::abi_rename_raw(Id::ROOT, &hidden, &self.original).is_ok() {
                    self.inode.moved(&hidden, self.original);
                    // Under the names lock a removal waits for, which reads
                    // the flag again once it holds it (`remove_hidden`).
                    self.inode.orphan.store(false, Ordering::SeqCst);
                }
            }
            // Its last name is gone.
            (Some(hidden), true) => crate::fs::watch::attributes(&hidden),
            (None, true) => self.inode.forget(&self.original),
            (None, false) => {}
        }
    }
}

/// The open file that `rename(from, to)` takes the name `to` from, left where
/// it is.
pub(super) fn replaced(from: &str, to: &str) -> Result<Option<Displaced>, FsError> {
    let Some(inode) = try_find(to)? else {
        return Ok(None);
    };
    let same_file = try_find(from)?.is_some_and(|source| Arc::ptr_eq(&source, &inode));
    Ok(Some(Displaced {
        inode,
        parked: None,
        original: canonical(to),
        same_file,
    }))
}

/// Before `rename(from, to)` replaces `to` (the caller holds [`names_lock`]):
/// if `to` is an open file it is being unlinked, so its last name is parked
/// and its descriptors keep their data. Two names of one file are no
/// replacement at all (the rename is a no-op, [`Displaced::same_file`]), and a
/// file with another name left only loses this one.
pub(in crate::fs) fn displace(id: Id, from: &str, to: &str) -> Result<Option<Displaced>, FsError> {
    let Some(replaced) = replaced(from, to)? else {
        return Ok(None);
    };
    if replaced.same_file || replaced.inode.links() > 1 {
        return Ok(Some(replaced));
    }
    let Displaced {
        inode, original, ..
    } = replaced;
    let hidden = match orphan(id, &inode, to)? {
        Parked::Open(hidden) => {
            #[cfg(lazyos_tests)]
            after_displace();
            hidden
        }
        // Closed meanwhile: back under its name, which the rename replaces
        // as it would any closed file's (and a failed rename keeps). If it
        // cannot go back, the rename takes the free name all the same and
        // the hidden one is left for removal, as the file is replaced.
        Parked::Closed(hidden) => {
            if let Err(error) = crate::fs::abi_rename_raw(Id::ROOT, &hidden, &original) {
                crate::trace::event!(
                    tracefmt::Channel::Fs,
                    "UNPARK",
                    error = alloc::format!("{error:?}").as_str(),
                    hidden = hidden.as_str(),
                );
                queue(inode);
            }
            return Ok(None);
        }
    };
    Ok(Some(Displaced {
        inode,
        parked: Some(hidden),
        original,
        same_file: false,
    }))
}
