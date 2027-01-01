//! Being told of changes to files (docs/architecture/file-watches.md): what
//! `inotify` and `os.lazy.fswatch.v1` are made of.
//!
//! A [`Watcher`] holds marks on files and directories and a queue of events.
//! The filesystem layer reports what happens through the functions here, each
//! after the change and only if it took place; native and Linux calls both
//! come by ([`super::coherence`], [`super::openfile`]). While nobody watches
//! anything a report is one atomic load.
//!
//! A mark is on a *name*, kept in the open-file registry's canonical form
//! ([`super::nodes::abi_canonical`]), and follows it through renames of the
//! file or of a directory above it. What is done by another hard link of the
//! file is not seen, but for what is done with it open.
//!
//! Locking: one [`Lock`](crate::sync::lock::Lock) for all of it, a leaf. No
//! path is looked up and nobody is woken under it, and a [`Watcher`] is never
//! dropped under it: its end takes the lock.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::nodes::abi_canonical;
use super::vfs::{FileKind, FsError, Id};
use super::{abi_stat, hidden};

mod table;
mod watcher;

#[cfg(lazyos_tests)]
pub use table::{usage, Share, EVENT_BYTES_MAX, WATCH_BYTES_MAX};
pub use table::{Event, EVENTS_MAX, INSTANCES_MAX, WATCHES_MAX};
#[cfg(lazyos_tests)]
pub use watcher::BEFORE_MARK;
pub use watcher::{Add, Error, Wait, Watcher};

use table::{active, TABLE};

/// What can happen, numbered as Linux's `IN_*`.
pub const ACCESS: u32 = 0x1;
pub const MODIFY: u32 = 0x2;
pub const ATTRIB: u32 = 0x4;
pub const CLOSE_WRITE: u32 = 0x8;
pub const CLOSE_NOWRITE: u32 = 0x10;
pub const OPEN: u32 = 0x20;
pub const MOVED_FROM: u32 = 0x40;
pub const MOVED_TO: u32 = 0x80;
pub const CREATE: u32 = 0x100;
pub const DELETE: u32 = 0x200;
pub const DELETE_SELF: u32 = 0x400;
pub const MOVE_SELF: u32 = 0x800;
/// All of these: what may be asked for.
pub const ALL: u32 = 0xfff;
/// Told without being asked for.
pub const UNMOUNT: u32 = 0x2000;
pub const OVERFLOW: u32 = 0x4000;
pub const IGNORED: u32 = 0x8000;
/// Set beside the event when it is about a directory.
pub const IS_DIR: u32 = 0x4000_0000;

/// The directory and the name of `key`; none for the root.
fn split(key: &str) -> Option<(&str, &str)> {
    let (dir, name) = key.rsplit_once('/')?;
    let dir = if dir.is_empty() { "/" } else { dir };
    (!name.is_empty()).then_some((dir, name))
}

/// [`split`] for telling the directory's watchers: the hidden name of an
/// unlinked file is nobody's business.
fn told(key: &str) -> Option<(&str, &str)> {
    split(key).filter(|(_, name)| !hidden::is_reserved(name))
}

fn wake(mut watchers: Vec<Arc<Watcher>>) {
    // Each once, however much it has to be told.
    watchers.sort_unstable_by_key(Arc::as_ptr);
    watchers.dedup_by(|one, other| Arc::ptr_eq(one, other));
    for watcher in watchers {
        watcher.wake();
    }
}

/// `kind` happened to the file `key`: its directory's watchers are told with
/// its name, then its own.
fn report(key: &str, kind: u32, dir: bool) {
    let kind = kind | if dir { IS_DIR } else { 0 };
    let mut woken = Vec::new();
    {
        let mut table = TABLE.lock();
        if let Some((parent, name)) = told(key) {
            table.post(parent, kind, name, 0, &mut woken);
        }
        table.post(key, kind, "", 0, &mut woken);
    }
    wake(woken);
}

/// `path` came to be, if `made` says so.
pub(super) fn made<T>(path: &str, dir: bool, made: &Result<T, FsError>) {
    if made.is_err() || !active() {
        return;
    }
    let key = abi_canonical(path);
    let kind = CREATE | if dir { IS_DIR } else { 0 };
    let mut woken = Vec::new();
    if let Some((parent, name)) = told(&key) {
        TABLE.lock().post(parent, kind, name, 0, &mut woken);
    }
    wake(woken);
}

/// `path` is gone, if `gone` says so, and with it the marks on it.
pub(super) fn gone(path: &str, dir: bool, gone: &Result<(), FsError>) {
    if gone.is_err() || !active() {
        return;
    }
    let key = abi_canonical(path);
    let mut woken = Vec::new();
    {
        let mut table = TABLE.lock();
        if let Some((parent, name)) = told(&key) {
            if !dir {
                // Its link count changed.
                table.post(&key, ATTRIB, "", 0, &mut woken);
            }
            let kind = DELETE | if dir { IS_DIR } else { 0 };
            table.post(parent, kind, name, 0, &mut woken);
        }
        table.end(&key, DELETE_SELF, &mut woken);
    }
    wake(woken);
}

/// The open file `path` lost its last name and lives on as `hidden`, which the
/// marks on it have followed ([`Move::follow`]) until its last close.
pub(super) fn parked(path: &str, hidden: &str) {
    if !active() {
        return;
    }
    let (key, hidden) = (abi_canonical(path), abi_canonical(hidden));
    let mut woken = Vec::new();
    {
        let mut table = TABLE.lock();
        table.post(&hidden, ATTRIB, "", 0, &mut woken);
        if let Some((parent, name)) = told(&key) {
            table.post(parent, DELETE, name, 0, &mut woken);
        }
    }
    wake(woken);
}

/// A rename about to be made, while somebody watches.
pub(super) struct Move {
    from: String,
    to: String,
    what: Moved,
}

enum Moved {
    File,
    Dir,
    /// The look at it failed.
    Unknown,
}

/// What the rename of `from` to `to` will mean to watchers. `None` if nobody
/// watches, or if both name one file: then it does nothing and says it worked.
/// The caller holds the names of the filesystem.
pub(super) fn moving(from: &str, to: &str) -> Option<Move> {
    if !active() {
        return None;
    }
    let (from_key, to_key) = (abi_canonical(from), abi_canonical(to));
    let what = match abi_stat(Id::ROOT, from) {
        Ok(moved) if moved.kind == FileKind::Dir => Moved::Dir,
        Ok(moved) if moved.nlink > 1 => match abi_stat(Id::ROOT, to) {
            Ok(there) if there.ino == moved.ino => return None,
            Ok(_) | Err(FsError::NotFound) => Moved::File,
            Err(_) => Moved::Unknown,
        },
        Ok(_) => Moved::File,
        Err(_) => Moved::Unknown,
    };
    (from_key != to_key).then_some(Move {
        from: from_key,
        to: to_key,
        what,
    })
}

impl Move {
    /// The rename was made: marks on a file it replaced end, and those on what
    /// moved go along. Nobody is told of the move itself.
    pub(super) fn follow(&self) {
        if matches!(self.what, Moved::Unknown) {
            // Nobody knows what has which name now, so no mark may stay.
            table::ended(&self.from, IGNORED);
            table::ended(&self.to, IGNORED);
            return;
        }
        let mut woken = Vec::new();
        {
            let mut table = TABLE.lock();
            if matches!(self.what, Moved::File) {
                table.post(&self.to, ATTRIB, "", 0, &mut woken);
            }
            table.end(&self.to, DELETE_SELF, &mut woken);
        }
        wake(woken);
        table::retarget(&self.from, &self.to);
    }

    /// Tell of a rename that somebody asked for, after [`follow`](Self::follow).
    pub(super) fn tell(&self) {
        let kind = match self.what {
            Moved::Dir => IS_DIR,
            Moved::File | Moved::Unknown => 0,
        };
        let mut woken = Vec::new();
        {
            let mut table = TABLE.lock();
            let cookie = table.next_cookie();
            for (key, moved) in [(&self.from, MOVED_FROM), (&self.to, MOVED_TO)] {
                if let Some((parent, name)) = told(key) {
                    table.post(parent, moved | kind, name, cookie, &mut woken);
                }
            }
            table.post(&self.to, MOVE_SELF, "", 0, &mut woken);
        }
        wake(woken);
    }
}

/// The contents of the file `path` changed.
pub(super) fn modified(path: &str) {
    if active() {
        report(&abi_canonical(path), MODIFY, false);
    }
}

/// The attributes of `path` changed.
pub fn attributes(path: &str) {
    if !active() {
        return;
    }
    let key = abi_canonical(path);
    // Whether it is a directory takes a lookup, for those who listen only.
    if TABLE.lock().listens(&key, split(&key).map(|(dir, _)| dir)) {
        report(&key, ATTRIB, is_dir(&key));
    }
}

/// Something was done with an open file: [`OPEN`], [`ACCESS`], [`MODIFY`] or a
/// close. `names` gives the name it was opened by, empty if that is gone, whose
/// directory is told, and every name the file is known by, whose marks are.
pub(super) fn open_file(names: impl FnOnce() -> (String, Vec<String>), kind: u32) {
    if !active() {
        return;
    }
    let (opened, known) = names();
    let mut woken = Vec::new();
    {
        let mut table = TABLE.lock();
        if let Some((parent, name)) = told(&opened) {
            table.post(parent, kind, name, 0, &mut woken);
        }
        for name in &known {
            table.post(name, kind, "", 0, &mut woken);
        }
    }
    wake(woken);
}

/// The filesystem at `point` was unmounted: the marks in it end.
pub(super) fn unmounted(point: &str) {
    super::openfile::covered(point);
    if active() {
        table::ended(point, UNMOUNT);
    }
}

/// A filesystem was mounted at `point`: what the marks at and below it were on
/// is covered, and they end, so that they tell nothing of what is there now.
pub(super) fn mounted(point: &str) {
    super::openfile::covered(point);
    if active() {
        table::ended(point, IGNORED);
    }
}

/// Mount `fs` at `point` in the Linux ABI table alone (the suite).
#[cfg(lazyos_tests)]
pub fn mount_for_test(point: &str, fs: Arc<dyn super::vfs::Filesystem>) -> Result<(), FsError> {
    let flags = super::vfs::MountFlags::default();
    super::abi_with(|vfs| vfs.mount(point, fs, flags)).unwrap_or(Err(FsError::NotFound))?;
    mounted(point);
    Ok(())
}

/// Unmount it again; [`ended_for_test`] is to follow.
#[cfg(lazyos_tests)]
pub fn unmount_for_test(point: &str) -> Result<(), FsError> {
    super::abi_with(|vfs| vfs.unmount(point)).unwrap_or(Err(FsError::NotFound))
}

/// [`unmounted`], for the suite.
#[cfg(lazyos_tests)]
pub fn ended_for_test(point: &str) {
    unmounted(point);
}

fn is_dir(path: &str) -> bool {
    abi_stat(Id::ROOT, path).is_ok_and(|meta| meta.kind == FileKind::Dir)
}
