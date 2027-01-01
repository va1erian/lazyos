//! The naming syscalls that don't open a descriptor: `mkdir`/`mkdirat`,
//! `rmdir`, `unlink`/`unlinkat`, `rename`/`renameat`, `access`, `umask`,
//! `faccessat`. Split out of [`super::path`] (which keeps path
//! resolution and `open`/`openat`) purely to stay under the file size limit;
//! the two are one responsibility and share its helpers freely.

use crate::fs::vfs::{self, FileKind, FsError, Id, Last};

use super::attr::AT_EMPTY_PATH;
use super::cwd::{
    dirfd_arg, last_of, names_dot, read_path, resolve_at, user_path, AT_FDCWD, AT_SYMLINK_NOFOLLOW,
};
use super::errno::{err, fs_err, EINVAL, ENOENT};
use super::path::synthetic_meta;

/// `unlinkat(2)` flag: remove a directory instead of a file.
const AT_REMOVEDIR: u64 = 0x200;

/// `mkdir(path, mode)`.
pub(super) fn sys_mkdir(path: u64, mode: u64) -> u64 {
    sys_mkdirat(AT_FDCWD, path, mode)
}

/// `mkdirat(dirfd, path, mode)`.
pub(super) fn sys_mkdirat(dirfd: u64, path: u64, mode: u64) -> u64 {
    match user_path(dirfd, path, Last::New) {
        Ok(path) => mkdir_path(&path, mode),
        Err(code) => code,
    }
}

fn mkdir_path(path: &str, mode: u64) -> u64 {
    let mode = match (mode & 0o7777) as u16 {
        0 => 0o777,
        mode => mode,
    };
    match crate::fs::abi_mkdir(Id::current(), path, mode) {
        Ok(_) => 0,
        Err(error) => fs_err(error),
    }
}

/// `rmdir(path)`.
pub(super) fn sys_rmdir(path: u64) -> u64 {
    unlink_at(AT_FDCWD, path, true)
}

/// `unlink(path)`.
pub(super) fn sys_unlink(path: u64) -> u64 {
    unlink_at(AT_FDCWD, path, false)
}

/// `unlinkat(dirfd, path, flags)`: `AT_REMOVEDIR` selects `rmdir` semantics.
pub(super) fn sys_unlinkat(dirfd: u64, path: u64, flags: u64) -> u64 {
    unlink_at(dirfd, path, flags & AT_REMOVEDIR != 0)
}

/// Remove the file (or, with `directory`, the empty directory) `(dirfd, path)`
/// names.
fn unlink_at(dirfd: u64, path: u64, directory: bool) -> u64 {
    let raw = match read_path(path) {
        Ok(raw) => raw,
        Err(code) => return code,
    };
    // `rmdir(".")` is refused, not resolved: see `names_dot`.
    if directory && names_dot(&raw) {
        return err(EINVAL);
    }
    if raw.is_empty() {
        return err(ENOENT);
    }
    let path = match resolve_at(dirfd, &raw, Last::Entry) {
        Ok(path) => path,
        Err(code) => return code,
    };
    let result = if directory {
        crate::fs::abi_rmdir(Id::current(), &path)
    } else {
        crate::fs::abi_unlink(Id::current(), &path)
    };
    match result {
        Ok(()) => 0,
        Err(error) => fs_err(error),
    }
}

/// `rename(oldpath, newpath)`.
pub(super) fn sys_rename(from: u64, to: u64) -> u64 {
    sys_renameat(AT_FDCWD, from, AT_FDCWD, to)
}

/// `renameat(olddirfd, oldpath, newdirfd, newpath)`.
pub(super) fn sys_renameat(from_dirfd: u64, from: u64, to_dirfd: u64, to: u64) -> u64 {
    match (
        user_path(from_dirfd, from, Last::Entry),
        user_path(to_dirfd, to, Last::Entry),
    ) {
        (Ok(from), Ok(to)) => rename_paths(&from, &to),
        (Err(code), _) | (_, Err(code)) => code,
    }
}

/// `renameat2(olddirfd, old, newdirfd, new, flags)`: no flags is `renameat`,
/// `RENAME_NOREPLACE` refuses an existing target with `EEXIST`. `RENAME_EXCHANGE`
/// and `RENAME_WHITEOUT` need filesystem support no backend has (`EINVAL`).
pub(super) fn sys_renameat2(from_dirfd: u64, from: u64, to_dirfd: u64, to: u64, flags: u64) -> u64 {
    const RENAME_NOREPLACE: u64 = 1;
    if flags & !RENAME_NOREPLACE != 0 {
        return err(EINVAL);
    }
    match (
        user_path(from_dirfd, from, Last::Entry),
        user_path(to_dirfd, to, Last::Entry),
    ) {
        (Ok(from), Ok(to)) => {
            // Checked just before the rename: another process could create
            // the target only if the rename itself blocked on the disk first.
            if flags & RENAME_NOREPLACE != 0 && super::path::resolve(&to).is_ok() {
                return err(super::errno::EEXIST);
            }
            rename_paths(&from, &to)
        }
        (Err(code), _) | (_, Err(code)) => code,
    }
}

fn rename_paths(from: &str, to: &str) -> u64 {
    match crate::fs::abi_rename(Id::current(), from, to) {
        Ok(()) => 0,
        Err(error) => fs_err(error),
    }
}

/// Whether `id` may use `path` as `mask` (`vfs::READ`/`WRITE`/`EXECUTE`)
/// asks: the ABI mounts first, then the fabricated entries, which carry a mode
/// of their own. `NotFound` when nothing is there.
pub(super) fn check_path(id: Id, path: &str, mask: u8) -> Result<(), FsError> {
    match crate::fs::abi_check(id, path, mask) {
        Ok(_) => Ok(()),
        Err(FsError::NotFound) => match synthetic_meta(path) {
            Some(meta) => vfs::check_access(&meta, id, mask),
            None => Err(FsError::NotFound),
        },
        Err(error) => Err(error),
    }
}

/// `access(path, mode)`: POSIX mode bits (`F_OK`=0, `X_OK`=1, `W_OK`=2,
/// `R_OK`=4) line up with the VFS masks, so they pass straight through.
pub(super) fn sys_access(path: u64, mode: u64) -> u64 {
    sys_faccessat(AT_FDCWD, path, mode)
}

/// `faccessat(dirfd, path, mode)`.
pub(super) fn sys_faccessat(dirfd: u64, path: u64, mode: u64) -> u64 {
    access_at(dirfd, path, mode, 0)
}

/// `faccessat2(dirfd, path, mode, flags)`. `AT_EACCESS` asks about the
/// effective ids, the others about the real ones (the links on the way are
/// followed with the effective ids in both); `AT_SYMLINK_NOFOLLOW` asks about a link itself, whose
/// mode refuses nobody.
pub(super) fn sys_faccessat2(dirfd: u64, path: u64, mode: u64, flags: u64) -> u64 {
    if mode & !0o7 != 0 || flags & !(AT_SYMLINK_NOFOLLOW | AT_EACCESS | AT_EMPTY_PATH) != 0 {
        return err(EINVAL);
    }
    if flags & AT_EMPTY_PATH != 0 && read_path(path).is_ok_and(|path| path.is_empty()) {
        return access_fd(asker(flags), dirfd, (mode & 0o7) as u8);
    }
    access_at(dirfd, path, mode, flags)
}

/// Use the effective ids instead of the real ones.
const AT_EACCESS: u64 = 0x200;

/// Who an access check with `flags` is about.
fn asker(flags: u64) -> Id {
    if flags & AT_EACCESS != 0 {
        Id::current()
    } else {
        Id::real()
    }
}

/// `faccessat2` with `AT_EMPTY_PATH`: what the descriptor itself is open on.
fn access_fd(id: Id, dirfd: u64, mask: u8) -> u64 {
    let dirfd = dirfd_arg(dirfd);
    if dirfd == AT_FDCWD {
        return match check_path(id, &crate::task::cwd(), mask) {
            Ok(()) => 0,
            Err(error) => fs_err(error),
        };
    }
    let attrs = match super::stat::fd_attrs(dirfd) {
        Ok(attrs) => attrs,
        Err(code) => return code,
    };
    let is_dir = attrs.mode & u32::from(vfs::S_IFMT) == u32::from(vfs::S_IFDIR);
    let meta = vfs::Meta {
        kind: if is_dir {
            FileKind::Dir
        } else {
            FileKind::File
        },
        size: attrs.size,
        mode: attrs.mode as u16 & 0o7777,
        uid: attrs.uid,
        gid: attrs.gid,
        nlink: attrs.nlink,
        times: attrs.times,
        ino: attrs.ino,
    };
    match vfs::check_access(&meta, id, mask) {
        Ok(()) => 0,
        Err(error) => fs_err(error),
    }
}

fn access_at(dirfd: u64, path: u64, mode: u64, flags: u64) -> u64 {
    let last = last_of(flags);
    let path = match user_path(dirfd, path, last) {
        Ok(path) => path,
        Err(code) => return code,
    };
    let mut kept_link = false;
    if last == Last::Keep {
        match crate::fs::abi_stat(Id::current(), &path) {
            Ok(meta) => kept_link = meta.kind == FileKind::Symlink,
            // Made up, or missing: `check_path` tells.
            Err(FsError::NotFound) => {}
            // Asking again would record a label's refusal twice.
            Err(error) => return fs_err(error),
        }
    }
    let mask = if kept_link { 0 } else { (mode & 0o7) as u8 };
    match check_path(asker(flags), &path, mask) {
        Ok(()) => 0,
        Err(error) => fs_err(error),
    }
}

/// `umask(mask)`: set the ABI creation mask, return the previous one.
pub(super) fn sys_umask(mask: u64) -> u64 {
    crate::fs::abi_set_umask((mask & 0o777) as u16) as u64
}
