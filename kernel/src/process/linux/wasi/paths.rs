//! The path calls: `path_open`, `path_filestat_get`, `path_create_directory`,
//! `path_remove_directory`, `path_unlink_file`, `path_rename`,
//! `path_readlink`.
//!
//! WASI's capability rule: a path is relative to a directory descriptor
//! and names nothing outside that directory. [`resolve`] refuses an
//! absolute path and a `..` that would climb above the descriptor's
//! directory (`NOTCAPABLE`), folding the rest lexically, which is the real
//! answer here: the VFS has no symbolic links. What the program may then
//! do with the path is its identity's question, asked by the same VFS
//! checks as any open. This scopes WASI's path calls; it is no sandbox:
//! a WASI program that imports `lazyos.syscall` names absolute paths
//! through native calls, and its identity is the boundary there as here.
//! The library alias of Linux opens (`libpath`) is not applied.

use alloc::string::String;
use alloc::vec::Vec;

use super::fds::filestat_of;
use super::user::{path, put, put_u32};
use super::{halves, linux, Ret};
use crate::fs::vfs::Id;
use crate::process::linux::abi::O_DIRECTORY;
use crate::process::linux::errno::fs_err;
use crate::process::linux::{cwd, fd as lfd, path as lpath, stat};
use wasiabi::{errno, fdflags, oflags, rights};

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

/// The absolute path `raw` names under directory descriptor `dirfd`, or
/// `NOTCAPABLE` when it would leave that directory.
pub(super) fn resolve(dirfd: u64, raw: &str) -> Result<String, u16> {
    if raw.is_empty() {
        return Err(errno::NOENT);
    }
    if raw.starts_with('/') {
        return Err(errno::NOTCAPABLE);
    }
    let base = cwd::dir_path_of_fd(dirfd).map_err(super::lerr)?;
    let mut parts: Vec<&str> = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop().ok_or(errno::NOTCAPABLE)?;
            }
            name => parts.push(name),
        }
    }
    let mut full: String = base.trim_end_matches('/').into();
    for part in parts {
        full = alloc::format!("{full}/{part}");
    }
    if full.is_empty() {
        full = String::from("/");
    }
    Ok(full)
}

/// The path of `(dirfd, ptr, len)`, resolved.
fn named(dirfd: u64, ptr: u64, len: u64) -> Result<String, u16> {
    resolve(dirfd, &path(ptr, len)?)
}

/// The Linux open flags of a `path_open`: the access its rights ask for,
/// and its open and descriptor flags.
fn open_flags(oflag: u64, fdflag: u64, base: u64) -> Result<u64, u16> {
    if oflag & !u64::from(oflags::ALL) != 0 || fdflag & !u64::from(fdflags::ALL) != 0 {
        return Err(errno::INVAL);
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

/// `path_open(fd, dirflags, path, len, oflags, rights_base,
/// rights_inheriting, fdflags, out)`, packed as `[fd | dirflags << 32,
/// path | len << 32, oflags | fdflags << 32, rights_base,
/// rights_inheriting, out]`. Symbolic links do not exist, so `dirflags`
/// changes nothing; inheriting rights are advisory.
pub(super) fn open(a: [u64; 6]) -> Ret {
    let (dirfd, _) = halves(a[0]);
    let (ptr, len) = halves(a[1]);
    let (oflag, fdflag) = halves(a[2]);
    let flags = open_flags(oflag, fdflag, a[3])?;
    let full = named(dirfd, ptr, len)?;
    let fd = linux(lpath::open_named(&full, flags, 0o666))?;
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
    let full = named(dirfd, ptr, len)?;
    let attrs = stat::path_attrs(&full).map_err(super::lerr)?;
    put(out, &filestat_of(&attrs).to_bytes())
}

/// `path_create_directory(fd, path, len)`.
pub(super) fn create_directory(dirfd: u64, ptr: u64, len: u64) -> Ret {
    let full = named(dirfd, ptr, len)?;
    crate::fs::abi_mkdir(Id::current(), &full, 0o777)
        .map(drop)
        .map_err(vfs)
}

/// `path_remove_directory` (`directory`) and `path_unlink_file`. The
/// descriptor's own directory is not removed through it.
pub(super) fn remove(dirfd: u64, ptr: u64, len: u64, directory: bool) -> Ret {
    let raw = path(ptr, len)?;
    let full = resolve(dirfd, &raw)?;
    let base = cwd::dir_path_of_fd(dirfd).map_err(super::lerr)?;
    if full == base {
        return Err(errno::INVAL);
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
    crate::fs::abi_rename(Id::current(), &from, &to).map_err(vfs)
}

/// `path_readlink(fd, path, len, ...)`: there are no links, so a path
/// that names something names no link.
pub(super) fn readlink(dirfd: u64, ptr: u64, len: u64) -> Ret {
    let full = named(dirfd, ptr, len)?;
    stat::path_attrs(&full).map_err(super::lerr)?;
    Err(errno::INVAL)
}
