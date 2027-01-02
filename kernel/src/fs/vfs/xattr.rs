//! Extended attributes on the [`Vfs`]: who may read, change and list them.
//! What is stored, and how much of it, is the filesystem's business (ext2 and
//! the ramfs keep them).
//!
//! The name decides, by its first part, and the rules are Linux's:
//!
//! * `user.*` belongs to whoever may read or write the file. Only files and
//!   directories have them: the permission bits of a link, a FIFO or a device
//!   say who may use it, not who may store data with it. In a sticky directory
//!   such as `/tmp` only the directory's owner sets them on the directory;
//! * `trusted.*` is root's alone; anybody else is told that there is none;
//! * `security.*` can be read by whoever reaches the file and changed by root.
//!   Nothing in LazyOS acts on one: a label comes from the program's package
//!   (docs/security-model.md), never from a file's attributes;
//! * any other name is refused, `system.posix_acl_access` too: a list that is
//!   stored but not enforced would promise a protection that is not there.
//!
//! A confined label needs a read grant for the file to read or list, and a
//! write grant to change, whatever the name.

use alloc::string::String;
use alloc::vec::Vec;

use super::table::Pin;
use super::{
    check_access, confine_gate, FileKind, Filesystem, FsError, Id, Meta, Path, Vfs, READ, S_ISVTX,
    WRITE,
};
use crate::ipc::confine::Access;

/// The longest name, its first part included.
pub const XATTR_NAME_MAX: usize = 255;
/// The longest value a call may bring; a filesystem may take less.
pub const XATTR_VALUE_MAX: usize = 65536;

/// What setting an attribute does about one that is there, or is not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XattrMode {
    /// Write it either way.
    Any,
    /// Only a new one ([`FsError::Exists`]).
    Create,
    /// Only one that is there ([`FsError::NoAttribute`]).
    Replace,
}

/// How the caller comes to the node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// By its path: every directory on the way needs search permission.
    Name,
    /// By a descriptor: the path was searched when that was opened.
    Open,
}

/// Who an attribute belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Space {
    User,
    Trusted,
    Security,
}

impl Space {
    fn of(name: &str) -> Result<Space, FsError> {
        if name.len() > XATTR_NAME_MAX {
            return Err(FsError::NameTooLong);
        }
        let spaces = [
            ("user.", Space::User),
            ("trusted.", Space::Trusted),
            ("security.", Space::Security),
        ];
        let (rest, space) = spaces
            .iter()
            .find_map(|(prefix, space)| Some((name.strip_prefix(prefix)?, *space)))
            .ok_or(FsError::NotSupported)?;
        if rest.is_empty() || rest.contains('\0') {
            return Err(FsError::Invalid);
        }
        Ok(space)
    }

    /// Whether `id` may read such an attribute of a node, or with `write`
    /// change it.
    fn allows(self, id: Id, meta: &Meta, write: bool) -> Result<(), FsError> {
        // A read that may not be is answered as if there were nothing.
        let refusal = if write {
            FsError::NotPermitted
        } else {
            FsError::NoAttribute
        };
        match self {
            Space::Trusted if !id.is_root() => Err(refusal),
            Space::Security if write && !id.is_root() => Err(refusal),
            Space::Trusted | Space::Security => Ok(()),
            Space::User => {
                let owner = id.is_root() || id.uid == meta.uid;
                match meta.kind {
                    FileKind::File => {}
                    FileKind::Dir if !write || owner || meta.mode & S_ISVTX == 0 => {}
                    FileKind::Dir | FileKind::Symlink | FileKind::Fifo => return Err(refusal),
                }
                check_access(meta, id, if write { WRITE } else { READ })
            }
        }
    }
}

/// Whether a list of names shows `name` to `id`.
fn may_see(id: Id, name: &str) -> bool {
    id.is_root() || !name.starts_with("trusted.")
}

/// What `id` is told about the attribute `name` of something that is no file
/// of any filesystem, such as a pipe behind a descriptor.
pub fn without_node(id: Id, name: &str, write: bool) -> FsError {
    let like_a_fifo = Meta {
        ino: 0,
        mode: 0,
        uid: id.uid,
        gid: id.gid,
        size: 0,
        kind: FileKind::Fifo,
        times: super::Times::default(),
        nlink: 1,
    };
    match Space::of(name).and_then(|space| space.allows(id, &like_a_fifo, write)) {
        Ok(()) => FsError::NotSupported,
        Err(error) => error,
    }
}

impl Vfs {
    /// The value of the attribute `name` of `path`.
    pub fn get_xattr(
        &self,
        id: Id,
        path: &str,
        reach: Reach,
        name: &str,
    ) -> Result<Vec<u8>, FsError> {
        let space = Space::of(name)?;
        self.read_attributes(
            id,
            path,
            reach,
            |meta| space.allows(id, meta, false),
            |fs, rel| fs.get_xattr(rel, name),
        )
    }

    /// The names of `path`'s attributes, less those `id` may not know of.
    /// Like the file's other metadata, they need no permission on the file.
    pub fn list_xattrs(&self, id: Id, path: &str, reach: Reach) -> Result<Vec<String>, FsError> {
        let mut names =
            self.read_attributes(id, path, reach, |_| Ok(()), |fs, rel| fs.list_xattrs(rel))?;
        names.retain(|name| may_see(id, name));
        Ok(names)
    }

    /// Give `path` the attribute `name` with `value`.
    pub fn set_xattr(
        &self,
        id: Id,
        path: &str,
        reach: Reach,
        name: &str,
        value: &[u8],
        mode: XattrMode,
    ) -> Result<(), FsError> {
        if value.len() > XATTR_VALUE_MAX {
            return Err(FsError::NoSpace);
        }
        self.change_attribute(id, path, reach, name, |fs, rel| {
            fs.set_xattr(rel, name, value, mode)
        })
    }

    /// Take the attribute `name` from `path`.
    pub fn remove_xattr(
        &self,
        id: Id,
        path: &str,
        reach: Reach,
        name: &str,
    ) -> Result<(), FsError> {
        self.change_attribute(id, path, reach, name, |fs, rel| fs.remove_xattr(rel, name))
    }

    fn read_attributes<T>(
        &self,
        id: Id,
        path: &str,
        reach: Reach,
        allow: impl Fn(&Meta) -> Result<(), FsError>,
        read: impl FnOnce(&dyn Filesystem, &str) -> Result<T, FsError>,
    ) -> Result<T, FsError> {
        let path = Path::parse(path);
        confine_gate(id, &path, Access::Read)?;
        let (pin, _names) = self.guarded_hold(&path, |layout| {
            self.reach_node(id, &path, reach, &allow, layout, false)
        })?;
        self.call(&pin.fs, |fs| read(fs, &pin.rel))
    }

    fn change_attribute(
        &self,
        id: Id,
        path: &str,
        reach: Reach,
        name: &str,
        change: impl FnOnce(&dyn Filesystem, &str) -> Result<(), FsError>,
    ) -> Result<(), FsError> {
        let space = Space::of(name)?;
        let path = Path::parse(path);
        confine_gate(id, &path, Access::Write)?;
        let allow = |meta: &Meta| space.allows(id, meta, true);
        let (pin, _names) = self.guarded_hold(&path, |layout| {
            self.reach_node(id, &path, reach, &allow, layout, true)
        })?;
        let (changed, updated) = self.call(&pin.fs, |fs| {
            let changed = change(fs, &pin.rel);
            (changed, fs.stat(&pin.rel).ok())
        });
        // The change time moved.
        self.lock().settle_insert(&path, &pin, updated, false);
        changed
    }

    /// The pin of `path` once `id` has reached it and `allow` agrees, in
    /// `layout` (`None`: restart, see [`Vfs::guarded`]).
    fn reach_node(
        &self,
        id: Id,
        path: &Path,
        reach: Reach,
        allow: &dyn Fn(&Meta) -> Result<(), FsError>,
        layout: u64,
        writable: bool,
    ) -> Result<Option<Pin>, FsError> {
        let meta = match reach {
            Reach::Name => self.check_path(id, path, 0)?,
            Reach::Open => self.stat_path(path)?,
        };
        allow(&meta)?;
        self.pin_in(path, layout, writable)
    }
}
