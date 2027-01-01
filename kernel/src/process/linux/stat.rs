//! The `stat` family: `stat`, `lstat` (of a symbolic link itself), `fstat`,
//! and `newfstatat`. They all gather an [`Attrs`]
//! ([`fd_attrs`] or [`path_attrs`], which [`super::statx`] reuses) and write
//! them in the CPU's `struct stat` layout (`abi::fill_stat`).

use crate::fs::vfs::{Id, Last, Meta, Times};
use crate::task::{self, Fd, FdKind};

use super::cwd::{user_path, AT_FDCWD};
use super::errno::{err, fs_err, EBADF};
use super::fd::{fd_meta_get, FdMeta};
use super::flags::{S_IFCHR, S_IFIFO, S_IFREG, S_IFSOCK};
use super::path::{resolve, Target};

/// What the stat-family calls report about a file: type and mode, size, inode,
/// owner, link count and the three timestamps (whole seconds; nodes with no
/// backing file report zero).
pub(super) struct Attrs {
    pub(super) mode: u32,
    pub(super) size: u64,
    pub(super) ino: u64,
    pub(super) uid: u32,
    pub(super) gid: u32,
    pub(super) times: Times,
    /// `st_nlink`: the file's names (hard links) as its filesystem counts
    /// them; `1` for anything no directory names.
    pub(super) nlink: u32,
}

impl Attrs {
    /// A node with no recorded owner (a terminal, a pipe, an eventfd): root's.
    pub(super) fn anonymous(mode: u32, size: u64, ino: u64) -> Attrs {
        Attrs {
            mode,
            size,
            ino,
            uid: 0,
            gid: 0,
            times: Times::default(),
            nlink: 1,
        }
    }

    fn of(meta: &Meta) -> Attrs {
        Attrs {
            mode: u32::from(meta.mode),
            size: meta.size,
            ino: meta.ino,
            uid: meta.uid,
            gid: meta.gid,
            times: meta.times,
            nlink: meta.nlink,
        }
    }
}

/// The current metadata of a snapshot descriptor's file, so `fstat` sees a
/// later `chmod` or write. Only while the path still names the same inode the
/// descriptor opened: after an unlink or a replacing rename, the snapshot's
/// own record is the truth.
fn live_meta(opened: &FdMeta) -> Option<Meta> {
    let path = opened.path.as_deref()?;
    crate::fs::abi_stat(Id::ROOT, path)
        .ok()
        .filter(|meta| meta.ino == opened.ino)
}

/// The attributes of an open descriptor (`fstat`, and `statx` with
/// `AT_EMPTY_PATH`); `-EBADF` for one that is not open.
pub(super) fn fd_attrs(fd: u64) -> Result<Attrs, u64> {
    match task::fd_kind(fd as usize) {
        FdKind::File => Ok(match fd_meta_get(fd as usize) {
            Some(opened) => match live_meta(&opened) {
                Some(meta) => Attrs::of(&meta),
                // The open recorded the VFS mode/ino/size/owner; report those.
                None => Attrs {
                    mode: opened.mode,
                    size: task::fd_size(fd as usize).unwrap_or(0),
                    ino: opened.ino,
                    uid: opened.uid,
                    gid: opened.gid,
                    times: Times::default(),
                    nlink: 1,
                },
            },
            // A description made without a record of its open.
            None => {
                let size = task::fd_size(fd as usize).unwrap_or(0);
                Attrs::anonymous(S_IFREG | 0o444, size, fd)
            }
        }),
        FdKind::Vfs => super::vfsfd::meta_of(fd).map(|meta| Attrs::of(&meta)),
        FdKind::Memfd => super::memfd::attrs(fd),
        FdKind::Queue => super::mqueue::attrs(fd),
        FdKind::Terminal | FdKind::Pty => {
            let (uid, gid) = super::tty::fd_owner(fd);
            let attrs = Attrs::anonymous(S_IFCHR | 0o620, 0, super::tty::fd_ino(fd));
            Ok(Attrs { uid, gid, ..attrs })
        }
        FdKind::Pipe => match task::fd_clone(fd as usize) {
            Some(Fd::Fifo { ref file }) => file.stat().map(|meta| Attrs::of(&meta)).map_err(fs_err),
            _ => Ok(Attrs::anonymous(S_IFIFO | 0o600, 0, fd)),
        },
        FdKind::Socket | FdKind::Listener | FdKind::Unbound | FdKind::Inet => {
            Ok(Attrs::anonymous(S_IFSOCK | 0o600, 0, fd))
        }
        // eventfd/epoll fds are anonymous inodes; a regular-file mode is the
        // closest the stat ABI gets.
        FdKind::EventFd | FdKind::Epoll | FdKind::Endpoint | FdKind::Watch => {
            Ok(Attrs::anonymous(S_IFREG | 0o600, 0, fd))
        }
        FdKind::Closed => Err(err(EBADF)),
    }
}

/// The attributes of the file at the absolute ABI path `path`.
pub(super) fn path_attrs(path: &str) -> Result<Attrs, u64> {
    match resolve(path) {
        Ok(Target::Node(meta)) | Ok(Target::Synthetic(meta)) => Ok(Attrs::of(&meta)),
        Err(error) => Err(fs_err(error)),
    }
}

/// Write `attrs` as a `struct stat` at `buf`, or pass the error through.
fn reply(attrs: Result<Attrs, u64>, buf: u64) -> u64 {
    match attrs {
        Ok(attrs) => {
            super::abi::fill_stat(buf, &attrs);
            0
        }
        Err(code) => code,
    }
}

pub(super) fn sys_fstat(fd: u64, buf: u64) -> u64 {
    reply(fd_attrs(fd), buf)
}

/// `stat(path, buf)`.
pub(super) fn sys_stat_path(path: u64, buf: u64) -> u64 {
    stat_named(path, buf, Last::Follow)
}

/// `lstat(path, buf)`.
pub(super) fn sys_lstat(path: u64, buf: u64) -> u64 {
    stat_named(path, buf, Last::Keep)
}

fn stat_named(path: u64, buf: u64, last: Last) -> u64 {
    match user_path(AT_FDCWD, path, last) {
        Ok(path) => reply(path_attrs(&path), buf),
        Err(code) => code,
    }
}

/// `newfstatat(dirfd, path, buf, flags)`: `stat` relative to `dirfd`, or to the
/// descriptor itself for an empty path with `AT_EMPTY_PATH`. Shares its lookup
/// with `statx`, so the two agree on every path form.
pub(super) fn sys_newfstatat(dirfd: u64, path: u64, buf: u64, flags: u64) -> u64 {
    reply(super::statx::lookup(dirfd, path, flags), buf)
}
