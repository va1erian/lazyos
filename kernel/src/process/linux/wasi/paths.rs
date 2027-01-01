//! The path calls: `path_open`, `path_filestat_get`, `path_create_directory`,
//! `path_remove_directory`, `path_unlink_file`, `path_rename`,
//! `path_readlink`.
//!
//! WASI's capability rule: a path is relative to a directory descriptor
//! and names nothing outside that directory. [`resolve`] refuses an
//! absolute path and a `..` that would climb above the descriptor's
//! directory (`NOTCAPABLE`), folding the rest lexically. A symbolic link is never
//! followed (`LOOP`): it could lead out of the directory
//! (docs/architecture/symlinks.md, rule 8). What the program may then
//! do with the path is its identity's question, asked by the same VFS
//! checks as any open. This scopes WASI's path calls; it is no sandbox:
//! a WASI program that imports `lazyos.syscall` names absolute paths
//! through native calls, and its identity is the boundary there as here.
//! The library alias of Linux opens (`libpath`) is not applied.

use alloc::string::String;

use super::fds::{filestat_of, filetype_of};
use super::user::{path, put, put_u32};
use super::{halves, linux, Ret};
use crate::fs::vfs::Id;
use crate::process::linux::abi::O_DIRECTORY;
use crate::process::linux::errno::{err, fs_err, EOPNOTSUPP};
use crate::process::linux::{cwd, fd as lfd, path as lpath, stat};
use wasiabi::{errno, fdflags, filetype, oflags, rights};

/// Linux's open flags, as `open_named` takes them.
const O_WRONLY: u64 = 0o1;
const O_RDWR: u64 = 0o2;
const O_CREAT: u64 = 0o100;
const O_EXCL: u64 = 0o200;
const O_TRUNC: u64 = 0o1000;
const O_APPEND: u64 = 0o2000;
const O_NONBLOCK: u64 = 0o4000;

/// A VFS error as a WASI errno.
fn vfs(error: crate::fs::vfs::FsError) -> u16 {
    super::lerr(fs_err(error))
}

/// A path resolved under a directory descriptor: the absolute path, and
/// whether it must name a directory (it ends in `/`, `.` or `..`, as
/// POSIX reads a trailing slash).
pub(super) struct Named {
    pub(super) full: String,
    pub(super) dir: bool,
}

/// Whether `full` names a directory (`NOENT` when it names nothing).
fn is_dir(full: &str) -> Result<bool, u16> {
    let attrs = stat::path_attrs(full).map_err(super::lerr)?;
    Ok(attrs.mode & 0o170000 == 0o040000)
}

/// The path `raw` names under directory descriptor `dirfd`, or
/// `NOTCAPABLE` when it would leave that directory. A `..` steps out of
/// a directory only: `file/..` is `NOTDIR`, as a walk of the tree says,
/// not a lexical fold. The result stays below `PATH_MAX`.
pub(super) fn resolve(dirfd: u64, raw: &str) -> Result<Named, u16> {
    if raw.is_empty() {
        return Err(errno::NOENT);
    }
    if raw.starts_with('/') {
        return Err(errno::NOTCAPABLE);
    }
    let base = cwd::dir_path_of_fd(dirfd).map_err(super::lerr)?;
    let mut full: String = base.trim_end_matches('/').into();
    let mut depth = 0usize;
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                depth = depth.checked_sub(1).ok_or(errno::NOTCAPABLE)?;
                if !is_dir(&full)? {
                    return Err(errno::NOTDIR);
                }
                let cut = full.rfind('/').unwrap_or(0);
                full.truncate(cut);
            }
            name => {
                if full.len() + 1 + name.len() >= cwd::PATH_MAX {
                    return Err(errno::NAMETOOLONG);
                }
                full.push('/');
                full.push_str(name);
                depth += 1;
            }
        }
    }
    if full.is_empty() {
        full = String::from("/");
    }
    let last = raw.rsplit('/').next().unwrap_or("");
    let dir = matches!(last, "" | "." | "..");
    if dir && !is_dir(&full).unwrap_or(true) {
        return Err(errno::NOTDIR);
    }
    Ok(Named { full, dir })
}

/// The path of `(dirfd, ptr, len)`, resolved.
fn named(dirfd: u64, ptr: u64, len: u64) -> Result<Named, u16> {
    resolve(dirfd, &path(ptr, len)?)
}

/// The Linux open flags of a `path_open`: the access its rights ask for,
/// and its open and descriptor flags.
fn open_flags(oflag: u64, fdflag: u64, base: u64) -> Result<u64, u16> {
    if oflag & !u64::from(oflags::ALL) != 0 || fdflag & !u64::from(fdflags::ALL) != 0 {
        return Err(errno::INVAL);
    }
    // Synchronous writes are not offered (the volume is write-back and
    // syncs at `fd_sync`): refused rather than dropped.
    let sync = fdflags::DSYNC | fdflags::RSYNC | fdflags::SYNC;
    if fdflag & u64::from(sync) != 0 {
        return Err(errno::NOTSUP);
    }
    let read = base & rights::FD_READ != 0;
    let write = base & rights::FD_WRITE != 0;
    // Truncating is writing: without the write right it is refused, not
    // dropped by a read-only open.
    if oflag & u64::from(oflags::TRUNC) != 0 && !write {
        return Err(errno::NOTCAPABLE);
    }
    let mut flags = match (read, write) {
        (true, true) => O_RDWR,
        (false, true) => O_WRONLY,
        _ => 0,
    };
    let pairs = [
        (u64::from(oflags::CREAT), O_CREAT),
        (u64::from(oflags::EXCL), O_EXCL),
        (u64::from(oflags::TRUNC), O_TRUNC),
        (u64::from(oflags::DIRECTORY), O_DIRECTORY),
    ];
    for (wasi, flag) in pairs {
        if oflag & wasi != 0 {
            flags |= flag;
        }
    }
    if fdflag & u64::from(fdflags::APPEND) != 0 {
        flags |= O_APPEND;
    }
    if fdflag & u64::from(fdflags::NONBLOCK) != 0 {
        flags |= O_NONBLOCK;
    }
    Ok(flags)
}

/// The mode of a file a WASI program creates. WASI has no modes, so a
/// program cannot ask for one; it gets its owner's alone, the mode the apps
/// ask for on the PC where they care (`atomicfile`'s writes, LazyAgent's
/// conversations, the print spool; stage WA4b2): a WASI build of them
/// keeps that privacy rather than falling back to the umask's 0644.
const FILE_MODE: u64 = 0o600;
/// The mode of a directory a WASI program creates: its owner's alone.
const DIR_MODE: u16 = 0o700;

/// For a WASI program, which has no way to say that it expects a FIFO: what
/// it opens as a file must not wait for somebody else.
pub(super) fn refuse_fifo(_id: Id, _path: &str, _flags: u64) -> u64 {
    err(EOPNOTSUPP)
}

/// `path_open(fd, dirflags, path, len, oflags, rights_base,
/// rights_inheriting, fdflags, out)`, packed as `[fd | dirflags << 32,
/// path | len << 32, oflags | fdflags << 32, rights_base,
/// rights_inheriting, out]`. Symbolic links are never followed, so
/// `dirflags` changes nothing, and a FIFO is not opened (`NOTSUP`); inheriting rights are advisory.
pub(super) fn open(a: [u64; 6]) -> Ret {
    let (dirfd, _) = halves(a[0]);
    let (ptr, len) = halves(a[1]);
    let (oflag, fdflag) = halves(a[2]);
    let mut flags = open_flags(oflag, fdflag, a[3])?;
    let named = named(dirfd, ptr, len)?;
    if named.dir {
        flags |= O_DIRECTORY;
    }
    let fd = linux(lpath::open_named(
        &named.full,
        flags,
        FILE_MODE,
        refuse_fifo,
    ))?;
    let Ok(number) = u32::try_from(fd) else {
        let _ = lfd::sys_close(fd);
        return Err(errno::MFILE);
    };
    put_u32(a[5], number).inspect_err(|_| {
        let _ = lfd::sys_close(fd);
    })
}

/// `path_filestat_get(fd, flags, path, len, out)`.
pub(super) fn filestat_get(dirfd: u64, ptr: u64, len: u64, out: u64) -> Ret {
    let full = named(dirfd, ptr, len)?.full;
    let attrs = stat::path_attrs(&full).map_err(super::lerr)?;
    put(out, &filestat_of(&attrs).to_bytes())
}

/// `path_create_directory(fd, path, len)`.
pub(super) fn create_directory(dirfd: u64, ptr: u64, len: u64) -> Ret {
    let full = named(dirfd, ptr, len)?.full;
    crate::fs::abi_mkdir(Id::current(), &full, DIR_MODE)
        .map(drop)
        .map_err(vfs)
}

/// `path_remove_directory` (`directory`) and `path_unlink_file`. The
/// descriptor's own directory is not removed through it; a directory is
/// not removed by a name ending in `.` (`INVAL`, as Linux's `rmdir`), and
/// a name ending in `/` unlinks nothing (`ISDIR` or `NOTDIR`).
pub(super) fn remove(dirfd: u64, ptr: u64, len: u64, directory: bool) -> Ret {
    let raw = path(ptr, len)?;
    let Named { full, dir } = resolve(dirfd, &raw)?;
    let base = cwd::dir_path_of_fd(dirfd).map_err(super::lerr)?;
    if full == base || (directory && cwd::names_dot(&raw)) {
        return Err(errno::INVAL);
    }
    if !directory && dir {
        return Err(if is_dir(&full)? {
            errno::ISDIR
        } else {
            errno::NOTDIR
        });
    }
    let result = if directory {
        crate::fs::abi_rmdir(Id::current(), &full)
    } else {
        crate::fs::abi_unlink(Id::current(), &full)
    };
    result.map_err(vfs)
}

/// `path_rename(fd, old, old_len, new_fd, new, new_len)`.
pub(super) fn rename(a: [u64; 6]) -> Ret {
    let from = named(a[0], a[1], a[2])?;
    let to = named(a[3], a[4], a[5])?;
    // A trailing `/` on either name says "a directory": the source must
    // be one (`resolve` checked a name that exists).
    if to.dir && !from.dir && !is_dir(&from.full)? {
        return Err(errno::NOTDIR);
    }
    crate::fs::abi_rename(Id::current(), &from.full, &to.full).map_err(vfs)
}

/// `path_readlink(fd, path, len, ...)`: a WASI program goes through no link
/// and reads none (`NOTSUP`); any other path that names something is `INVAL`.
pub(super) fn readlink(dirfd: u64, ptr: u64, len: u64) -> Ret {
    let full = named(dirfd, ptr, len)?.full;
    let attrs = stat::path_attrs(&full).map_err(super::lerr)?;
    Err(if filetype_of(attrs.mode) == filetype::SYMBOLIC_LINK {
        errno::NOTSUP
    } else {
        errno::INVAL
    })
}
