//! VFS vocabulary: mode bits, metadata, ids, errors and the permission checks.

use super::attr::Times;
use crate::ipc::credentials;
use alloc::string::String;

/// Type and mode bits (Linux values); `mode` in [`Meta`] uses these.
#[cfg_attr(not(lazyos_tests), allow(dead_code))] // masked by tests/diagnostics
pub const S_IFMT: u16 = 0o170000;
/// Regular file.
pub const S_IFREG: u16 = 0o100000;
/// Directory.
pub const S_IFDIR: u16 = 0o040000;
/// Symbolic link.
pub const S_IFLNK: u16 = 0o120000;
/// FIFO (named pipe).
pub const S_IFIFO: u16 = 0o010000;
/// Set-user-ID and set-group-ID: `chown` clears both on a regular file, and
/// `chmod` drops setgid for a caller outside the file's group (`setattr.rs`).
pub const S_ISUID: u16 = 0o4000;
pub const S_ISGID: u16 = 0o2000;
/// Sticky bit on a directory (see [`check_sticky`]).
pub const S_ISVTX: u16 = 0o1000;

/// Permission masks for [`check_access`], with the POSIX `R_OK`/`W_OK`/`X_OK`
/// values so `access(2)` can pass its mode straight through.
pub const READ: u8 = 4;
pub const WRITE: u8 = 2;
pub const EXECUTE: u8 = 1;

/// What kind of node an entry is. There is no device node: the ABI layer
/// fabricates those it has.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileKind {
    File,
    Dir,
    /// A symbolic link, which only [`Vfs::follow`](super::Vfs::follow) goes
    /// through (docs/architecture/symlinks.md).
    Symlink,
    /// A named pipe, which only [`Vfs::open_fifo`](super::Vfs::open_fifo)
    /// opens (docs/architecture/fifos.md).
    Fifo,
}

impl FileKind {
    /// Refuse anything but a directory; a link is [`FsError::Loop`].
    pub fn need_dir(self) -> Result<(), FsError> {
        match self {
            FileKind::Dir => Ok(()),
            FileKind::File | FileKind::Fifo => Err(FsError::NotDir),
            FileKind::Symlink => Err(FsError::Loop),
        }
    }

    /// Refuse anything but a regular file; a link is [`FsError::Loop`]. A
    /// FIFO is refused too, so nothing that reads a file can be made to wait
    /// for a writer that never comes.
    pub fn need_file(self) -> Result<(), FsError> {
        match self {
            FileKind::File => Ok(()),
            FileKind::Dir => Err(FsError::IsDir),
            FileKind::Symlink => Err(FsError::Loop),
            FileKind::Fifo => Err(FsError::Invalid),
        }
    }
}

/// Metadata for one node, as the trait and the caches carry it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Meta {
    /// Inode number within the mount. Not stable across mounts, so cache keys
    /// always pair it with the mount index.
    pub ino: u64,
    /// Full mode: type bits (`S_IF*`) plus `rwx` bits and suid/sgid/sticky.
    pub mode: u16,
    /// Owner uid, stamped from kernel credentials at creation.
    pub uid: u32,
    /// Owner gid, stamped from kernel credentials at creation.
    pub gid: u32,
    /// Size in bytes (directories report their serialized/entry size).
    pub size: u64,
    /// The node type, kept explicit so callers do not re-mask `mode`.
    pub kind: FileKind,
    /// Access, modification and change times (all zero where a backend keeps
    /// none, e.g. FAT and the fabricated ABI entries).
    pub times: Times,
    /// `st_nlink`: the names of a file (hard links); for a directory its `.`,
    /// its entry in the parent and each subdirectory's `..`. `1` where a
    /// backend keeps no count (FAT, the fabricated ABI entries).
    pub nlink: u32,
}

/// Capacity figures for one mounted filesystem, the payload of `statfs(2)`.
/// Blocks are `block_size` bytes; `blocks_free` is what could still be
/// allocated (the VFS reserves nothing for root, so it is also the figure an
/// unprivileged caller gets).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct StatFs {
    /// The Linux `f_type` magic that identifies the filesystem to `statfs`
    /// callers (`0xEF53` for ext2, `0x858458f6` for ramfs).
    pub magic: u32,
    pub block_size: u32,
    pub blocks: u64,
    pub blocks_free: u64,
    pub files: u64,
    pub files_free: u64,
    /// Longest file name a directory entry can hold.
    pub name_max: u32,
}

/// One directory entry: the name plus the target's inode and kind.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DirEntry {
    pub name: String,
    pub ino: u64,
    pub kind: FileKind,
}

/// A kernel-stamped `uid`/`gid` pair: the owner stamped on new nodes, or the
/// caller checked for access, plus the caller's label id. Linux tasks keep
/// their caps elsewhere ([`crate::ipc::credentials`]); the VFS needs the ids
/// and, for a task whose label is confined to a few paths, the label the file
/// gate ([`crate::ipc::confine`]) judges every path by.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Id {
    pub uid: u32,
    pub gid: u32,
    /// The caller's label id; `0` (unlabelled) for the kernel and for every
    /// identity built from just a uid and a gid.
    pub label: u32,
}

impl Id {
    /// The kernel/bring-up identity: uid 0, gid 0.
    #[cfg_attr(not(lazyos_tests), allow(dead_code))] // used by tests/diagnostics
    pub const ROOT: Id = Id {
        uid: 0,
        gid: 0,
        label: 0,
    };

    #[cfg_attr(not(lazyos_tests), allow(dead_code))] // used by tests/diagnostics
    pub const fn new(uid: u32, gid: u32) -> Id {
        Id { uid, gid, label: 0 }
    }

    /// An identity with a label, as a labelled task's credentials give it.
    #[cfg_attr(not(lazyos_tests), allow(dead_code))] // used by tests/diagnostics
    pub const fn with_label(uid: u32, gid: u32, label: u32) -> Id {
        Id { uid, gid, label }
    }

    /// The current task's kernel-stamped credentials, read once per VFS call
    /// so a file cannot be reached with forged identity.
    pub fn current() -> Id {
        let cred = credentials::of(crate::task::current());
        Id {
            uid: cred.uid,
            gid: cred.gid,
            label: cred.label_id,
        }
    }

    /// The same with the task's real ids, which `access(2)` asks about: what
    /// the program could do had it not lowered (or raised) itself.
    pub fn real() -> Id {
        let task = crate::task::current();
        Id {
            uid: credentials::ids_of(task, credentials::Whose::User).real,
            gid: credentials::ids_of(task, credentials::Whose::Group).real,
            label: credentials::of(task).label_id,
        }
    }

    /// Root bypasses the permission bits (documented in [`check_access`]).
    pub const fn is_root(self) -> bool {
        self.uid == 0
    }
}

/// Errors shared by the VFS and every filesystem implementation. The Linux ABI
/// layer maps each variant to its errno; [`FsError::message`] is the friendly
/// kernel-side text (serial logs, test failures).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FsError {
    NotFound,
    Exists,
    NotDir,
    IsDir,
    NotEmpty,
    Access,
    /// The caller lacks the ownership an operation needs (`EPERM`), as
    /// opposed to a missing permission bit ([`FsError::Access`], `EACCES`).
    NotPermitted,
    ReadOnly,
    Invalid,
    NoSpace,
    NameTooLong,
    NotSupported,
    /// The backing store failed or stopped answering (a user-space
    /// filesystem whose daemon died or timed out): `EIO`.
    Io,
    /// The file is a running program's image and cannot be written,
    /// truncated or opened for writing (`ETXTBSY`), or a file open for
    /// writing cannot become a program's image.
    TextBusy,
    /// The file already has as many names as its filesystem allows
    /// (`EMLINK`).
    TooManyLinks,
    /// The operation joins two mounts (a hard link across them, `EXDEV`).
    CrossDevice,
    /// A symbolic link where none is followed, or too many of them
    /// (`ELOOP`).
    Loop,
    /// The file has no extended attribute of that name (`ENODATA`).
    NoAttribute,
}

impl FsError {
    /// Human-readable text for logs and diagnostics; not an errno.
    pub fn message(self) -> &'static str {
        match self {
            FsError::NotFound => "no such file or directory",
            FsError::Exists => "file already exists",
            FsError::NotDir => "not a directory",
            FsError::IsDir => "is a directory",
            FsError::NotEmpty => "directory not empty",
            FsError::Access => "permission denied",
            FsError::NotPermitted => "operation not permitted",
            FsError::ReadOnly => "read-only filesystem",
            FsError::Invalid => "invalid argument",
            FsError::NoSpace => "no space left on device",
            FsError::NameTooLong => "file name too long",
            FsError::NotSupported => "operation not supported",
            FsError::Io => "input/output error",
            FsError::TextBusy => "text file busy",
            FsError::TooManyLinks => "too many links",
            FsError::CrossDevice => "invalid cross-device link",
            FsError::Loop => "too many levels of symbolic links",
            FsError::NoAttribute => "no such attribute",
        }
    }
}

/// Check the owner/group/other bits of `meta` against `mask` ([`READ`],
/// [`WRITE`], and/or [`EXECUTE`]).
///
/// The actor matches the owner bits when uids are equal, the group bits when
/// gids are equal (there are no supplementary groups yet), and the other bits
/// otherwise. Root bypasses the bits (`docs/security-model.md` section 4.1
/// grants that bypass to the kernel-init profile only, and uid 0 is that
/// profile until sessions land) with one exception, as on Linux: executing a
/// regular file needs at least one `x` bit even for root, or a `0644` file
/// could be run by init and by every root service. Directory search keeps the
/// full bypass.
pub fn check_access(meta: &Meta, id: Id, mask: u8) -> Result<(), FsError> {
    if mask == 0 {
        return Ok(());
    }
    if id.is_root() {
        return root_access(meta, mask);
    }
    let bits = if id.uid == meta.uid {
        (meta.mode >> 6) & 0o7
    } else if id.gid == meta.gid {
        (meta.mode >> 3) & 0o7
    } else {
        meta.mode & 0o7
    };
    if u16::from(mask) & bits == u16::from(mask) {
        Ok(())
    } else {
        Err(FsError::Access)
    }
}

/// Root's access: everything, except running a regular file that nobody may
/// execute (no `x` bit for owner, group or other).
fn root_access(meta: &Meta, mask: u8) -> Result<(), FsError> {
    let executes_file = mask & EXECUTE != 0 && meta.kind == FileKind::File;
    if executes_file && meta.mode & 0o111 == 0 {
        Err(FsError::Access)
    } else {
        Ok(())
    }
}

/// The sticky-bit rule for `unlink`/`rename` inside `dir` (mode `S_ISVTX`):
/// the actor must be root, the directory's owner, or the entry's owner.
pub fn check_sticky(dir: &Meta, entry: &Meta, id: Id) -> Result<(), FsError> {
    if dir.mode & S_ISVTX == 0 {
        return Ok(());
    }
    if id.is_root() || id.uid == dir.uid || id.uid == entry.uid {
        Ok(())
    } else {
        Err(FsError::Access)
    }
}
