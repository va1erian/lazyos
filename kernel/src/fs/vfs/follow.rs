//! The one place a symbolic link is followed.
//!
//! Every other [`Vfs`] operation acts on exactly the path it is given and
//! answers [`FsError::Loop`] when a link is in the way. [`Vfs::follow`] turns
//! a path as a program spelled it into one with no links in it, which the
//! operation then walks again with all its own checks: a component swapped
//! for a link in between makes the operation fail, never act elsewhere. The
//! rules and the reasons for them are in docs/architecture/symlinks.md.

use alloc::string::String;
use alloc::vec::Vec;

use crate::ipc::confine::{self, confined, Access};
use crate::task;

use super::{
    check_access, confine_gate, FileKind, FsError, Id, Meta, Path, Vfs, EXECUTE, S_ISVTX, WRITE,
};

/// Most links one path may go through (Linux's `MAXSYMLINKS`).
pub const MAX_LINKS_FOLLOWED: usize = 40;

/// Longest path, its NUL included, that a walk may be asked for or build
/// (`PATH_MAX`): it bounds the walk's work and memory.
pub const PATH_MAX: usize = 4096;

/// The first uid a person's account may have (`accountdb::FIRST_UID`). Below
/// it are root and the system services, which do not follow a user's links.
const FIRST_HUMAN_UID: u32 = 1000;

/// What the last component of a path means when it is a link.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Last {
    /// The link's target (`stat`, `open`).
    Follow,
    /// The link itself, or its target when the path ends in `/` (`lstat`).
    Keep,
    /// The link itself, as a name to take away: a path ending in `/` must
    /// name a directory (`unlink`, `rename`).
    Entry,
    /// The link itself, whatever the path ends in: a name to make, which one
    /// that is there already refuses (`mkdir`, `symlink`).
    New,
}

/// Most bytes of path still to walk at one time. A target adds to what is
/// left, so this bounds the memory one hostile chain of links can take.
const MAX_PENDING: usize = 2 * PATH_MAX;

/// Most components one call looks up: twice what the longest path holds. The
/// limit on links alone would let 40 of them ask for 80,000, each of which may
/// scan a whole directory.
const MAX_LOOKUPS: usize = PATH_MAX;

/// Components looked up between two offers of the CPU to other tasks.
const LOOKUPS_PER_TURN: usize = 64;

/// A walk in progress: the link-free path reached so far, and the components
/// still to look at, last one first.
struct Walk {
    done: Path,
    todo: Vec<String>,
    /// Bytes of each, a `/` per component included.
    done_bytes: usize,
    todo_bytes: usize,
    /// How many of `todo` are `..`.
    climbs: usize,
    /// How many links were gone through.
    links: usize,
    /// What the whole path was called at each of them.
    names: Vec<Name>,
    /// Whether the path must be a directory ([`asks_dir`]): the caller's own
    /// text says so, or that of a link in the last place.
    slash: bool,
}

/// What a path was called at a link on its way.
struct Name {
    path: String,
    /// Where in `Walk::todo` the components are that a later `..` removed from
    /// `path`: the name is wrong if one of them turns out to be a link.
    folded: Vec<usize>,
}

/// Where a path leads, with what the walk there learned.
pub struct Followed {
    /// The link-free path.
    pub path: String,
    /// What the whole path was called at every link gone through, in order: the
    /// path walked so far and all that was still to come. A name whose `..`
    /// leaves a link is left out: it leaves the link's target, so the text is
    /// no name of the file.
    pub names: Vec<String>,
    /// Whether the path must be a directory ([`asks_dir`]).
    pub asks_dir: bool,
}

/// Whether `raw` ends in `/` or `/.`, which asks for the directory it names, a
/// link in the last place followed.
pub fn asks_dir(raw: &str) -> bool {
    raw.ends_with('/') || raw.ends_with("/.")
}

impl Walk {
    /// Put `path`'s components in front of what is still to do.
    fn push(&mut self, path: &str) -> Result<(), FsError> {
        if self.todo_bytes + path.len() >= MAX_PENDING {
            return Err(FsError::NameTooLong);
        }
        for part in path.rsplit('/').filter(|part| !matches!(*part, "" | ".")) {
            self.todo_bytes += part.len() + 1;
            self.climbs += usize::from(part == "..");
            self.todo.push(String::from(part));
        }
        Ok(())
    }

    /// Take the next component off what is to do.
    fn next(&mut self) -> Option<String> {
        let part = self.todo.pop()?;
        self.todo_bytes -= part.len() + 1;
        self.climbs -= usize::from(part == "..");
        Some(part)
    }

    /// Step into `part`, unless the path would grow past [`PATH_MAX`].
    fn enter(&mut self, part: String) -> Result<(), FsError> {
        self.done_bytes += part.len() + 1;
        self.done.parts.push(part);
        if self.done_bytes >= PATH_MAX {
            return Err(FsError::NameTooLong);
        }
        Ok(())
    }

    fn step_back(&mut self) {
        if let Some(part) = self.done.parts.pop() {
            self.done_bytes -= part.len() + 1;
        }
    }

    fn restart(&mut self) {
        self.done.parts.clear();
        self.done_bytes = 0;
    }

    /// Step into `count` components at once, none of which is a link.
    fn advance(&mut self, count: usize) -> Result<(), FsError> {
        for _ in 0..count {
            if let Some(part) = self.next() {
                self.enter(part)?;
            }
        }
        Ok(())
    }

    /// Record what the path is called here, at a link.
    fn note_name(&mut self) {
        let at = self.todo.len();
        // `x/..` was folded away in a name as if `x` were no link. It is one.
        self.names.retain(|name| !name.folded.contains(&at));
        for name in &mut self.names {
            name.folded.retain(|place| *place < at);
        }
        let mut path = self.done.clone();
        let mut below: Vec<usize> = Vec::new();
        let mut folded = Vec::new();
        for (place, part) in self.todo.iter().enumerate().rev() {
            if part != ".." {
                path.parts.push(part.clone());
                below.push(place);
            } else if let Some(gone) = below.pop() {
                path.parts.pop();
                folded.push(gone);
            } else {
                return;
            }
        }
        let path = path.to_path_string();
        self.names.push(Name { path, folded });
    }

    fn climbs(&self) -> bool {
        self.climbs > 0
    }
}

impl Vfs {
    /// The link-free path that `raw` names for `id`, relative to `base` (a
    /// path already resolved, whose components are not looked at again).
    ///
    /// A component that does not exist is kept as spelled and left for the
    /// operation to report, so a path may name something that is about to be
    /// made, or something no mount holds. An error is about a link (one `id`
    /// may not reach or follow, or too many of them) or a path too long.
    pub fn follow(&self, id: Id, base: &str, raw: &str, last: Last) -> Result<String, FsError> {
        self.follow_noting(id, base, raw, last)
            .map(|followed| followed.path)
    }

    /// [`Vfs::follow`], with what was learned on the way.
    pub fn follow_noting(
        &self,
        id: Id,
        base: &str,
        raw: &str,
        last: Last,
    ) -> Result<Followed, FsError> {
        if raw.len() >= PATH_MAX {
            return Err(FsError::NameTooLong);
        }
        let mut walk = Walk {
            done: Path::parse(if raw.starts_with('/') { "/" } else { base }),
            todo: Vec::new(),
            done_bytes: 0,
            todo_bytes: 0,
            climbs: 0,
            links: 0,
            names: Vec::new(),
            slash: asks_dir(raw),
        };
        walk.done_bytes = walk.done.parts.iter().map(|part| part.len() + 1).sum();
        walk.push(raw)?;
        let follow_last = last == Last::Follow || (last == Last::Keep && walk.slash);
        let known = self.known_free(&walk);
        walk.advance(known)?;
        self.walk_links(id, &mut walk, follow_last)?;
        if last != Last::New && walk.slash {
            self.need_real_dir(id, &walk.done)?;
        }
        Ok(Followed {
            path: walk.done.to_path_string(),
            names: walk.names.into_iter().map(|name| name.path).collect(),
            asks_dir: walk.slash,
        })
    }

    fn walk_links(&self, id: Id, walk: &mut Walk, follow_last: bool) -> Result<(), FsError> {
        let mut looked = 0;
        while let Some(part) = walk.next() {
            crate::latency::window::poll_point();
            if part == ".." {
                walk.step_back();
                continue;
            }
            walk.enter(part)?;
            if walk.todo.is_empty() && !follow_last {
                return Ok(());
            }
            looked += 1;
            if looked > MAX_LOOKUPS {
                return Err(FsError::Loop);
            }
            if looked % LOOKUPS_PER_TURN == 0 {
                give_way()?;
            }
            if walk.climbs() && !self.may_look(id, &walk.done)? {
                continue;
            }
            match self.kind_of(&walk.done) {
                Some(FileKind::Symlink) => {}
                Some(_) => continue,
                // Nothing here, so nothing below it is a link either.
                None if !walk.climbs() => return walk.advance(walk.todo.len()),
                None => continue,
            }
            let Some(target) = self.follow_one(id, &walk.done)? else {
                continue; // no longer a link: the operation decides
            };
            walk.note_name();
            walk.links += 1;
            if walk.links > MAX_LINKS_FOLLOWED {
                return Err(FsError::Loop);
            }
            if target.starts_with('/') {
                walk.restart();
            } else {
                walk.step_back();
            }
            walk.slash |= walk.todo.is_empty() && asks_dir(&target);
            walk.push(&target)?;
        }
        Ok(())
    }

    /// Whether to look at `path`, a name that a later `..` takes away again: no
    /// operation will judge it, and what the walk does next tells whether it is
    /// a link. In a directory `id` may not search the walk ends here, as on
    /// Linux. A name out of a confined label's sight is passed over unseen, so
    /// the label is judged on the path it folds to, link or not. A directory
    /// that is not there, or is none, holds no name to keep from anybody.
    fn may_look(&self, id: Id, path: &Path) -> Result<bool, FsError> {
        if confined(id.label) && !confine::sees(id.label, &path.to_path_string()) {
            return Ok(false);
        }
        match self.stat_path(&path.parent()) {
            Ok(dir) if dir.kind == FileKind::Dir => check_access(&dir, id, EXECUTE)?,
            _ => {}
        }
        Ok(true)
    }

    /// How many of `walk`'s next components the caches know to be no links. A
    /// name is cached only after a walk that met none, so nothing above a
    /// cached name on its mount is one: one look answers for a whole path, or
    /// for all of it but the last name (a file about to be made).
    fn known_free(&self, walk: &Walk) -> usize {
        if walk.todo.is_empty() || walk.climbs() {
            return 0;
        }
        let mut parts = walk.done.parts.clone();
        parts.extend(walk.todo.iter().rev().cloned());
        let mut table = self.lock();
        for (end, left) in [(parts.len(), 0), (parts.len() - 1, 1)] {
            if let Some(meta) = table.peek(&parts[..end]) {
                if meta.kind != FileKind::Symlink {
                    return walk.todo.len() - left;
                }
            }
        }
        0
    }

    /// What `path` is, or `None` when nothing is there to look at. A mount
    /// that holds no links is not asked: any answer but a link will do.
    fn kind_of(&self, path: &Path) -> Option<FileKind> {
        {
            let table = self.lock();
            let mount = table.resolve_index(path).ok()?;
            if !table.mounts[mount].fs.has_symlinks() {
                return Some(FileKind::Dir);
            }
        }
        match self.stat_path(path) {
            Ok(meta) => Some(meta.kind),
            Err(_) => self.leads_to_mount(path).then_some(FileKind::Dir),
        }
    }

    /// The target of the link at `path`, if `id` may go through it; `None`
    /// when it is not a link (any more).
    fn follow_one(&self, id: Id, path: &Path) -> Result<Option<String>, FsError> {
        let dir = self.stat_path(&path.parent())?;
        let Some((link, target)) = self.link_at(id, path)? else {
            return Ok(None);
        };
        may_follow(id, &dir, &link)?;
        Ok(Some(target))
    }

    /// The text of the link at `path` (`readlink(2)`); [`FsError::Invalid`]
    /// when it is not a link.
    pub fn read_link(&self, id: Id, path: &str) -> Result<String, FsError> {
        let path = Path::parse(path);
        self.link_at(id, &path)?
            .map(|(_, target)| target)
            .ok_or(FsError::Invalid)
    }

    /// The link at `path` and its target, reached with `id`'s permissions.
    /// Both come from the filesystem in one hold of its names, never from the
    /// cache, so they are of one link: a name change in between would pair a
    /// trusted link's owner with another link's target.
    ///
    /// A confined label needs `Read` for a link and only `Stat` to be told
    /// that a name is none: libc's `realpath` asks that of every directory
    /// above a file, of which the label may see no more than the name.
    fn link_at(&self, id: Id, path: &Path) -> Result<Option<(Meta, String)>, FsError> {
        let (pin, _names) = self.guarded_hold(path, |layout| {
            self.check_path(id, path, 0)?;
            self.pin_in(path, layout, false)
        })?;
        let link: Option<(Meta, String)> = self.call(&pin.fs, |fs| {
            let meta = fs.stat(&pin.rel)?;
            if meta.kind != FileKind::Symlink {
                return Ok(None);
            }
            Ok::<_, FsError>(Some((meta, fs.read_link(&pin.rel)?)))
        })?;
        if link.is_some() {
            confine_gate(id, path, Access::Read)?;
        }
        Ok(link)
    }

    /// The rule for a path that ends in `/`. A name that is missing or
    /// out of `id`'s reach is the operation's to report.
    fn need_real_dir(&self, id: Id, path: &Path) -> Result<(), FsError> {
        // Asked, not checked: the operation records a refusal, once.
        if confined(id.label) && !confine::sees(id.label, &path.to_path_string()) {
            return Ok(());
        }
        match self.check_path(id, path, 0) {
            Ok(meta) if meta.kind != FileKind::Dir => Err(FsError::NotDir),
            _ => Ok(()),
        }
    }

    /// Make the symbolic link `path` holding `target`, owned by `id`. Its
    /// target is not looked at. The rules are `mkdir`'s, except that a
    /// confined label makes no links (docs/architecture/symlinks.md, rule 5).
    pub fn symlink(&self, id: Id, target: &str, path: &str) -> Result<Meta, FsError> {
        if target.is_empty() {
            return Err(FsError::NotFound);
        }
        if target.len() >= PATH_MAX {
            return Err(FsError::NameTooLong);
        }
        // No path has a NUL in it, and a C reader would see another target.
        if target.contains('\0') {
            return Err(FsError::Invalid);
        }
        let path = Path::parse(path);
        if path.is_root() {
            return Err(FsError::Exists);
        }
        let (pin, _names) = self.guarded_hold(&path, |layout| {
            match self.check_path(id, &path, 0) {
                Ok(_) if self.still_in(&path, layout) => return Err(FsError::Exists),
                Ok(_) => return Ok(None),
                Err(FsError::NotFound) => {}
                Err(error) => return Err(error),
            }
            self.check_path(id, &path.parent(), WRITE | EXECUTE)?;
            if crate::ipc::confine::confined(id.label) {
                return Err(FsError::NotPermitted);
            }
            self.pin_in(&path, layout, true)
        })?;
        let meta = self.call(&pin.fs, |fs| fs.symlink(&pin.rel, target, id))?;
        self.lock().settle_insert(&path, &pin, Some(meta), true);
        Ok(meta)
    }
}

/// Let other tasks run in a long walk, which holds nothing, and end it for a
/// task that is being killed (nobody is left to read the error). A task that
/// serves a disk goes on: it was let in because nobody was waiting in a
/// filesystem (`fsops::provider_would_wait`), which is true until it gives way.
fn give_way() -> Result<(), FsError> {
    if !task::scheduling() || !task::relax::can_block() {
        return Ok(());
    }
    if crate::block::provider::serves_disk(task::current()) {
        return Ok(());
    }
    if task::signal::fatal_pending() {
        return Err(FsError::Io);
    }
    task::switch::yield_now();
    Ok(())
}

/// Whether `id` may go through `link`, found in directory `dir`.
///
/// Root and the system services follow only links root or they themselves
/// made, so no user steers them. Anybody else is stopped only in a sticky
/// world-writable directory, where a link must be their own or its
/// directory's owner's (Linux's `fs.protected_symlinks`).
pub fn may_follow(id: Id, dir: &Meta, link: &Meta) -> Result<(), FsError> {
    let trusted = if id.uid < FIRST_HUMAN_UID {
        link.uid == 0 || link.uid == id.uid
    } else {
        let shared = dir.mode & S_ISVTX != 0 && dir.mode & 0o002 != 0;
        !shared || link.uid == id.uid || link.uid == dir.uid
    };
    if trusted {
        Ok(())
    } else {
        Err(FsError::Access)
    }
}
