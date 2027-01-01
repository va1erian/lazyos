//! The registry's names: following a rename, and asking which files are open
//! at or under a path. Split out of the parent module for the file-size limit.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

#[cfg(lazyos_tests)]
use super::find;
use super::{canonical, Inode, OpenFile, OPEN};
use crate::fs::watch;

/// The next number of [`Inode::opened_by`]; 0 stands for the file's own name.
static NEXT_OPENED: AtomicU64 = AtomicU64::new(1);

/// Most names of one file that are kept for its watchers. What is done through
/// a description opened by yet another is told under the file's current name.
const OPENED_MAX: usize = 16;

/// A name descriptions were opened by.
pub(super) struct Opened {
    number: u64,
    /// In [`canonical`] form and kept current across renames; empty once the
    /// name is gone.
    name: String,
    descriptions: usize,
}

impl OpenFile {
    /// Whether `other` may be open on the same file. Where a file is known by
    /// its name only (a FAT volume) two names of one file look like two files,
    /// so what the volume could take for one name counts as one.
    pub fn may_be(&self, other: &OpenFile) -> bool {
        if self.serial() == other.serial() {
            return true;
        }
        match (&self.inode.node, &other.inode.node) {
            (Some(one), Some(two)) if one.fs_key() != two.fs_key() => false,
            (Some(one), _) if one.stable() => false,
            (_, Some(two)) if two.stable() => false,
            _ => same_to_fat(&self.volume_path(), &other.volume_path()),
        }
    }
}

/// Whether FAT may take both for one name: it ignores case, and a long name has
/// a short one with a `~` beside it.
pub(crate) fn same_to_fat(one: &str, other: &str) -> bool {
    let lower = |name: &str| name.to_lowercase();
    one.contains('~') || other.contains('~') || lower(one) == lower(other)
}

impl Inode {
    /// Whether `path` is the file's current name.
    pub(super) fn is_named(&self, path: &str) -> bool {
        let names = self.names.lock();
        names.current && names.key == path
    }

    /// Give the file a new current name.
    pub(super) fn set_key(&self, key: String) {
        let mut names = self.names.lock();
        names.key = key;
        names.current = true;
    }

    /// The file itself went from `from` to `to`, its current name now, and the
    /// descriptions opened by that name with it.
    pub(super) fn moved(&self, from: &str, to: String) {
        {
            let mut names = self.names.lock();
            for open in names.opened.iter_mut().filter(|open| open.name == from) {
                open.name.clone_from(&to);
            }
        }
        self.set_key(to);
    }

    /// `path` no longer names this file, if it did (the last name known is
    /// kept).
    pub(super) fn forget(&self, path: &str) {
        let mut names = self.names.lock();
        if names.key == path {
            names.current = false;
        }
        for open in names.opened.iter_mut().filter(|open| open.name == path) {
            open.name.clear();
        }
    }

    /// A description was opened by the name `path`: the number it finds it
    /// under when its watchers are told.
    pub(super) fn opened_by(&self, path: String) -> u64 {
        let mut names = self.names.lock();
        names.covered = false;
        if let Some(open) = names.opened.iter_mut().find(|open| open.name == path) {
            open.descriptions += 1;
            return open.number;
        }
        if names.opened.len() >= OPENED_MAX {
            return 0;
        }
        let number = NEXT_OPENED.fetch_add(1, Ordering::Relaxed);
        names.opened.push(Opened {
            number,
            name: path,
            descriptions: 1,
        });
        number
    }

    /// A description that [`opened_by`](Self::opened_by) gave `number` is
    /// closing.
    pub(super) fn closed_by(&self, number: u64) {
        let mut names = self.names.lock();
        names.opened.retain_mut(|open| {
            open.descriptions -= usize::from(open.number == number);
            open.descriptions > 0
        });
    }

    /// The name the description `number` was opened by, empty if it is gone,
    /// and every name the file is known by.
    fn told_names(&self, number: u64) -> (String, Vec<String>) {
        let names = self.names.lock();
        if names.covered {
            return (String::new(), Vec::new());
        }
        let key = names.current.then_some(&names.key);
        let own = match number {
            0 => key,
            _ => {
                let mut opened = names.opened.iter();
                opened
                    .find(|open| open.number == number)
                    .map(|open| &open.name)
            }
        };
        let mut known: Vec<String> = Vec::new();
        for name in names.opened.iter().map(|open| &open.name).chain(key) {
            if !name.is_empty() && !known.contains(name) {
                known.push(name.clone());
            }
        }
        (own.cloned().unwrap_or_default(), known)
    }
}

impl OpenFile {
    /// Tell the watchers that `kind` was done with the file.
    pub(crate) fn tell(&self, kind: u32) {
        watch::open_file(|| self.inode.told_names(self.opened), kind);
    }
}

/// `name` after the rename of `from` to `to`, if it is at or below `from`.
fn renamed(name: &str, from: &str, to: &str) -> Option<String> {
    let rest = name.strip_prefix(from)?;
    // Only a whole component matches: `/a/b` is not under `/a/bc`.
    (rest.is_empty() || rest.starts_with('/')).then(|| alloc::format!("{to}{rest}"))
}

/// After a successful `rename(from, to)`: every open file at or under `from`
/// now lives at the same place under `to`.
pub(in crate::fs) fn retarget(raw_from: &str, raw_to: &str) {
    let from = canonical(raw_from);
    let to = canonical(raw_to);
    for inode in OPEN.lock().iter() {
        let mut guard = inode.names.lock();
        let names = &mut *guard;
        for open in &mut names.opened {
            if let Some(moved) = renamed(&open.name, &from, &to) {
                open.name = moved;
            }
        }
        // A name the file no longer has does not follow a rename of it.
        if !names.current {
            continue;
        }
        let Some(moved) = renamed(&names.key, &from, &to) else {
            continue;
        };
        let rest = &names.key[from.len()..];
        let itself = rest.is_empty();
        // The shown name follows in the alias it is shown in; one that was
        // opened by another alias of the filesystem takes the renamer's.
        let below = names
            .shown
            .strip_prefix(raw_from)
            .filter(|tail| tail.is_empty() || tail.starts_with('/'));
        let renamed = alloc::format!("{raw_to}{}", below.unwrap_or(rest));
        names.shown = renamed;
        names.key = moved;
        // A hidden entry itself renamed back into the tree is a file again,
        // not garbage to delete on the last close. (A rename of an ancestor
        // directory leaves an orphan an orphan.)
        if itself {
            inode.orphan.store(false, Ordering::Relaxed);
        }
    }
}

/// The name `path` was removed (an `unlink`, a `rename` over it) while its
/// file may live on under another name: no open file is reached by it any
/// more. A later open of a new file there registers that file anew.
pub(in crate::fs) fn forget_name(path: &str) {
    let path = canonical(path);
    for inode in OPEN.lock().iter() {
        inode.forget(&path);
    }
}

/// A filesystem was mounted at `point`, or the one there is gone: what is done
/// with the files open at or below it until now is not done with the files that
/// have their names from here on, so nobody is told of it.
pub(in crate::fs) fn covered(point: &str) {
    for inode in OPEN.lock().iter() {
        let mut names = inode.names.lock();
        if crate::task::holders::is_under(&names.key, point) {
            names.covered = true;
        }
    }
}

/// Test hook: a transient reference to the open inode named `path`, the way
/// `rmdir` holds one while it moves parked files (issue #612).
#[cfg(lazyos_tests)]
pub fn hold_for_test(path: &str) -> Option<alloc::boxed::Box<dyn core::any::Any>> {
    find(path).map(|inode| alloc::boxed::Box::new(inode) as alloc::boxed::Box<dyn core::any::Any>)
}

/// How many files are registered as open; the leak tests assert it returns to
/// its baseline.
#[cfg(lazyos_tests)]
pub fn open_files() -> usize {
    OPEN.lock().len()
}

/// The names of every open file at or under `prefix` (whole components).
/// Mappings keep a file registered after its descriptor closed, so this sees
/// what a descriptor scan of the task table does not.
pub fn paths_under(prefix: &str) -> alloc::vec::Vec<String> {
    let prefix = canonical(prefix);
    let mut found = alloc::vec::Vec::new();
    for inode in OPEN.lock().iter() {
        // Looked at in place: only a match is cloned, and only so many.
        let names = inode.names.lock();
        if crate::task::holders::is_under(&names.key, &prefix) {
            found.push(if inode.orphan.load(Ordering::Relaxed) {
                names.key.clone()
            } else {
                names.shown.clone()
            });
            if found.len() >= crate::task::holders::MAX_HOLDERS {
                break;
            }
        }
    }
    found
}
