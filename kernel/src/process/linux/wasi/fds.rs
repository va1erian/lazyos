//! The descriptor calls: `fd_close`, `fd_fdstat_get`, `fd_filestat_get`,
//! `fd_seek`, `fd_renumber` and the rest. A WASI descriptor is a task
//! descriptor; each call is the Linux personality's handler for it.

use super::user::{put, put_u64};
use super::{linux, Ret};
use crate::process::linux::stat::{self, Attrs};
use crate::process::linux::{fd as lfd, filesys};
use crate::task;
use wasiabi::layout::{self, Filestat};
use wasiabi::{errno, fdflags, filetype, rights, whence, RIGHTS_ALL};

/// The file type bits of a mode, and the types WASI names.
const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;
const S_IFLNK: u32 = 0o120000;
const S_IFCHR: u32 = 0o020000;
const S_IFSOCK: u32 = 0o140000;
/// Linux's `O_APPEND` and `O_NONBLOCK`, as `F_GETFL` reports them.
const O_APPEND: u64 = 0o2000;
const O_NONBLOCK: u64 = 0o4000;

/// The WASI file type of a mode (a pipe, which WASI cannot name, is
/// `unknown`).
pub(super) fn filetype_of(mode: u32) -> u8 {
    match mode & S_IFMT {
        S_IFDIR => filetype::DIRECTORY,
        S_IFREG => filetype::REGULAR_FILE,
        S_IFLNK => filetype::SYMBOLIC_LINK,
        S_IFCHR => filetype::CHARACTER_DEVICE,
        S_IFSOCK => filetype::SOCKET_STREAM,
        _ => filetype::UNKNOWN,
    }
}

/// The `filestat` of `attrs` (times in nanoseconds; none is before 1970
/// here).
pub(super) fn filestat_of(attrs: &Attrs) -> Filestat {
    let ns = |seconds: i64| {
        u64::try_from(seconds)
            .unwrap_or(0)
            .saturating_mul(1_000_000_000)
    };
    Filestat {
        dev: 0,
        ino: attrs.ino,
        filetype: filetype_of(attrs.mode),
        nlink: u64::from(attrs.nlink),
        size: attrs.size,
        atim: ns(attrs.times.atime),
        mtim: ns(attrs.times.mtime),
        ctim: ns(attrs.times.ctime),
    }
}

/// `fd_close(fd)`: a preopen closed is no longer one.
pub(super) fn close(fd: u64) -> Ret {
    linux(lfd::sys_close(fd))?;
    super::preopen::closed(fd);
    Ok(())
}

/// `fd_sync(fd)` and `fd_datasync(fd)`.
pub(super) fn sync(fd: u64) -> Ret {
    linux(filesys::sys_fsync(fd)).map(drop)
}

/// `fd_advise(fd, ...)`: advice, taken and not acted on, for an open
/// descriptor.
pub(super) fn advise(fd: u64) -> Ret {
    stat::fd_attrs(fd).map(drop).map_err(super::lerr)
}

/// `fd_allocate(fd, offset, len)`.
pub(super) fn allocate(fd: u64, offset: u64, len: u64) -> Ret {
    linux(filesys::sys_fallocate(fd, 0, offset, len)).map(drop)
}

/// `fd_fdstat_get(fd, out)`: its type, its `APPEND`/`NONBLOCK` flags, and
/// rights (advisory here: every right, but a stream has no seek, which
/// is how `isatty` tells a terminal).
pub(super) fn fdstat_get(fd: u64, out: u64) -> Ret {
    let attrs = stat::fd_attrs(fd).map_err(super::lerr)?;
    let kind = filetype_of(attrs.mode);
    let status = task::fd_status(fd as usize).unwrap_or(0);
    let mut flags = 0;
    if status & O_APPEND != 0 {
        flags |= fdflags::APPEND;
    }
    if status & O_NONBLOCK != 0 {
        flags |= fdflags::NONBLOCK;
    }
    let seekable = matches!(kind, filetype::DIRECTORY | filetype::REGULAR_FILE);
    let base = if seekable {
        RIGHTS_ALL
    } else {
        RIGHTS_ALL & !(rights::FD_SEEK | rights::FD_TELL)
    };
    put(out, &layout::fdstat(kind, flags, base, RIGHTS_ALL))
}

/// `fd_fdstat_set_flags(fd, flags)`: only `NONBLOCK` can change (the
/// others are fixed at open, as Linux's `F_SETFL` leaves them).
pub(super) fn set_flags(fd: u64, flags: u64) -> Ret {
    if flags & !u64::from(fdflags::ALL) != 0 {
        return Err(errno::INVAL);
    }
    if flags & !u64::from(fdflags::NONBLOCK | fdflags::APPEND) != 0 {
        return Err(errno::NOTSUP);
    }
    // `APPEND` cannot change after the open: asking to is `NOTSUP`, not
    // a success with no effect.
    let append = task::fd_status(fd as usize).ok_or(errno::BADF)? & O_APPEND != 0;
    if append != (flags & u64::from(fdflags::APPEND) != 0) {
        return Err(errno::NOTSUP);
    }
    let nonblock = flags & u64::from(fdflags::NONBLOCK) != 0;
    if task::fd_set_status(fd as usize, nonblock) {
        Ok(())
    } else {
        Err(errno::BADF)
    }
}

/// `fd_filestat_get(fd, out)`.
pub(super) fn filestat_get(fd: u64, out: u64) -> Ret {
    let attrs = stat::fd_attrs(fd).map_err(super::lerr)?;
    put(out, &filestat_of(&attrs).to_bytes())
}

/// `fd_filestat_set_size(fd, size)`.
pub(super) fn set_size(fd: u64, size: u64) -> Ret {
    linux(filesys::sys_ftruncate(fd, size)).map(drop)
}

/// `fd_seek(fd, offset, whence, out)` (and `fd_tell`, a seek by 0 from
/// the current place).
pub(super) fn seek(fd: u64, offset: u64, from: u64, out: u64) -> Ret {
    let from = match u8::try_from(from) {
        Ok(whence::SET) => 0,
        Ok(whence::CUR) => 1,
        Ok(whence::END) => 2,
        _ => return Err(errno::INVAL),
    };
    let attrs = stat::fd_attrs(fd).map_err(super::lerr)?;
    if !matches!(
        filetype_of(attrs.mode),
        filetype::DIRECTORY | filetype::REGULAR_FILE
    ) {
        return Err(errno::SPIPE);
    }
    let at = linux(lfd::sys_lseek(fd, offset, from))?;
    put_u64(out, at)
}

/// `fd_renumber(from, to)`: `to` becomes `from`'s description and `from`
/// closes. A preopen keeps its standing under its new number.
pub(super) fn renumber(from: u64, to: u64) -> Ret {
    if task::fd_kind(from as usize) == task::FdKind::Closed
        || task::fd_kind(to as usize) == task::FdKind::Closed
    {
        return Err(errno::BADF);
    }
    if from == to {
        return Ok(());
    }
    linux(lfd::sys_dup2(from, to))?;
    // `to` is `from`'s description now: the move is done, whatever the
    // close of the old number says (it was open a moment ago, so it
    // cannot be refused as unknown; a close error would leave a second
    // name, never a half move).
    super::preopen::renumbered(from, to);
    let _ = lfd::sys_close(from);
    Ok(())
}
