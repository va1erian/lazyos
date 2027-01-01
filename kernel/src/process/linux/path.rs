//! Path resolution and `open`/`openat`. The other syscalls that merely name a
//! path (`mkdir`, `rename`, `access`, `readlink`, ...) are in
//! [`super::pathops`]; this module is the one every one of them still goes
//! through, since [`resolve`] is the one place that decides what a Linux path
//! means: the ABI VFS mounts first (a copy-up overlay at `/`, a shared ramfs
//! at `/tmp`), then the kernel-fabricated entries this module invents —
//! synthetic directories ([`synthetic_dir`]) and BusyBox applet aliases
//! ([`applet_name`]) — so that `execvp("ls")` and `$PATH` lookups work
//! without a real `/bin` on disk.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::fs::vfs::{self, Created, FileKind, FsError, Id, Last, Meta};
use crate::ipc::confine;
use crate::process::image::VfsFile;
use crate::task::{self, Fd};

use super::abi::{O_DIRECTORY, O_NOFOLLOW};
use super::cwd::user_path;
use super::errno::{err, fs_err, EEXIST, EISDIR, ENOENT, ENOTDIR, EPERM, EROFS};
use super::fd::{file_meta, open_device_fd, open_snapshot};
use super::fifos;
use super::native::{BIN_DIRS, SYSTEM_BIN_DIR};
use super::vfsfd::open_vfs_fd;

/// `openat(2)` access mode mask.
pub(super) const O_ACCMODE: u64 = 0o3;
pub(super) const O_WRONLY: u64 = 0o1;
/// `openat(2)` flag bits with the generic values (`O_DIRECTORY` is the CPU's).
pub(super) const O_CREAT: u64 = 0o100;
const O_EXCL: u64 = 0o200;
pub(super) const O_TRUNC: u64 = 0o1000;
const O_APPEND: u64 = 0o2000;

/// How an `open` asked to use the file: the access mode plus `O_APPEND`.
#[derive(Clone, Copy)]
struct Access {
    read: bool,
    write: bool,
    append: bool,
}

impl Access {
    /// Decode `O_ACCMODE` (`O_RDONLY`=0, `O_WRONLY`=1, `O_RDWR`=2) and `O_APPEND`.
    fn from_flags(flags: u64) -> Access {
        Access {
            read: flags & O_ACCMODE != O_WRONLY,
            write: flags & O_ACCMODE != 0,
            append: flags & O_APPEND != 0,
        }
    }

    /// Read-only, as for a fabricated entry.
    const READ_ONLY: Access = Access {
        read: true,
        write: false,
        append: false,
    };
}

/// A plain applet name that isn't a real file aliases to the BusyBox binary,
/// but only where a command is looked up: one of the synthetic `$PATH`
/// directories ([`BIN_DIRS`]: `/bin/ls`, `/usr/local/bin/rhai`), `/system/bin`
/// (a session's `$PATH`, issue #508: `ls` there is BusyBox's while no file of
/// that name exists), or a bare name with no directory at all (the kernel's
/// own `execvp`-style callers).
///
/// Nowhere else: a resolved absolute path at `/` (`/nope`) or in some other
/// directory that merely has `bin` in it (an app's `/apps/<id>/bin/`)
/// must name a real file, or `stat` would report a file that does not exist
/// and `open(O_CREAT)` would refuse to create one there.
fn applet_name(path: &str) -> Option<&str> {
    let (dir, base) = match path.strip_prefix('/') {
        Some(absolute) => {
            let split = absolute.rfind('/').map_or(0, |at| at + 1);
            let (dir, base) = absolute.split_at(split);
            (Some(dir), base)
        }
        None => (None, path),
    };
    let in_bin_dir = match dir {
        Some(dir) => BIN_DIRS.contains(&dir) || dir == SYSTEM_BIN_DIR,
        None => !path.contains('/'),
    };
    let plain = !base.is_empty()
        && base.len() <= 12
        && !base.contains('.')
        && base
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    (plain && in_bin_dir).then_some(base)
}

/// The synthetic root directories that have no filesystem behind them yet
/// (`/tmp` is a real ramfs mount and resolves through the VFS).
fn synthetic_dir(path: &str) -> bool {
    matches!(
        path,
        "/" | "/bin" | "/sbin" | "/usr" | "/dev" | "/dev/pts" | "/proc" | "/etc"
    ) || super::procinfo::DIRS.contains(&path)
        || super::etcmap::is_dir(path)
}

/// The data devices (`/dev/null` and friends, see [`open_device_fd`]).
pub(super) const DEVICES: &[&str] = &[
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
];

/// Whether `path` is a fabricated character device node.
fn device_node(path: &str) -> bool {
    DEVICES.contains(&path)
        || matches!(
            path,
            "/dev/tty" | "/dev/console" | "/dev/tty0" | "/dev/tty1" | "/dev/ptmx"
        )
        || path
            .strip_prefix("/dev/pts/")
            .and_then(|n| n.parse::<u32>().ok())
            .is_some_and(|n| crate::tty::pty::Pty::find_slave(n).is_some())
}

/// Metadata for a kernel-fabricated entry: a synthetic directory, a `/proc`
/// file ([`super::procfs`]) or a BusyBox applet alias. Only used when the VFS has no node at `path`.
pub(super) fn synthetic_meta(path: &str) -> Option<Meta> {
    if synthetic_dir(path) {
        return Some(Meta {
            ino: 1,
            mode: vfs::S_IFDIR | 0o755,
            uid: 0,
            gid: 0,
            size: 0,
            kind: FileKind::Dir,
            times: vfs::Times::default(),
            nlink: 1,
        });
    }
    if let Some(meta) = super::procfs::meta(path) {
        return Some(meta);
    }
    if device_node(path) {
        let ((uid, gid), perm) = super::tty::node_owner(path);
        return Some(Meta {
            ino: super::tty::path_ino(path),
            mode: super::flags::S_IFCHR as u16 | perm,
            uid,
            gid,
            size: 0,
            kind: FileKind::File,
            times: vfs::Times::default(),
            nlink: 1,
        });
    }
    if let Some(target) = super::libpath::alias(path) {
        // `/lib/libfoo.so` is `/system/lib/libfoo.so` (`libpath`).
        return crate::fs::abi_stat(Id::current(), &target).ok();
    }
    if let Some(program) = system_bin_path(path) {
        // What `execve` of the name runs: the `/system/bin` program of that
        // name (`/usr/bin/wget` is `fetch` once `/system/bin/wget` exists),
        // else BusyBox's applet.
        let id = Id::current();
        return crate::fs::abi_stat(id, &program)
            .ok()
            .filter(|meta| meta.kind == FileKind::File)
            .or_else(|| crate::fs::abi_stat(id, fhs::bin::BUSYBOX).ok())
            .map(|meta| Meta {
                ino: 0,
                mode: vfs::S_IFREG | 0o555,
                uid: 0,
                gid: 0,
                size: meta.size,
                kind: FileKind::File,
                times: vfs::Times::default(),
                nlink: 1,
            });
    }
    None
}

/// Where a Linux path leads: a node on a mount, or a kernel-fabricated entry.
pub(super) enum Target {
    Node(Meta),
    Synthetic(Meta),
}

/// Resolve a path the way the Linux ABI sees it: the ABI VFS mounts first (a
/// copy-up overlay at `/`, a shared ramfs at `/tmp`), then the synthetic
/// directories and applet aliases. A permission error from the VFS is returned
/// as-is; only a miss falls through to the fabricated entries.
pub(super) fn resolve(path: &str) -> Result<Target, FsError> {
    match crate::fs::abi_stat(Id::current(), path) {
        Ok(meta) => return Ok(Target::Node(meta)),
        Err(FsError::NotFound) => {}
        Err(error) => return Err(error),
    }
    synthetic_meta(path)
        .map(Target::Synthetic)
        .ok_or(FsError::NotFound)
}

/// Whether `path` is a name the kernel makes up that is no directory: the VFS,
/// which refuses `name/` for its own files, does not know it.
pub(super) fn is_made_up_file(path: &str) -> bool {
    // Not asked for a name out of the caller's sight: that would record a
    // refusal, which the operation does itself.
    let label = Id::current().label;
    (!confine::confined(label) || confine::sees(label, path))
        && matches!(resolve(path), Ok(Target::Synthetic(meta)) if meta.kind != FileKind::Dir)
}

/// Load a file's bytes through the ABI VFS as `id`, with the BusyBox applet
/// alias (used by `open_path` for snapshot opens).
fn load_file_as(id: Id, path: &str) -> Result<Vec<u8>, FsError> {
    match crate::fs::abi_read(id, path) {
        Ok(data) => Ok(data),
        Err(FsError::NotFound) if applet_name(path).is_some() => {
            crate::fs::abi_read(id, fhs::bin::BUSYBOX).map_err(|_| FsError::NotFound)
        }
        Err(error) => Err(error),
    }
}

/// The `/system/bin` program an applet-shaped name stands for: `rhai`,
/// `/usr/local/bin/rhai` and `/bin/rhai` all mean `/system/bin/rhai` (issue
/// #319, docs/filesystem-plan.md F3). Only programs live in `/system/bin`, so
/// a data file can never shadow a BusyBox applet of the same name.
///
/// The volume is ext2, which is case-sensitive, and the name is used as typed:
/// `RHAI` is `/system/bin/RHAI`, which does not exist.
///
/// Where that name leads, if it is a link; one that may not be followed stays
/// as it is, for its use to report.
pub(super) fn system_bin_path(path: &str) -> Option<String> {
    let program = system_bin_name(path)?;
    let real = crate::fs::abi_follow(Id::current(), "/", &program, vfs::Last::Follow);
    Some(real.unwrap_or(program))
}

/// [`system_bin_path`] before any link is followed.
pub(super) fn system_bin_name(path: &str) -> Option<String> {
    let base = applet_name(path)?;
    Some(format!("{}/{base}", fhs::SYSTEM_BIN))
}

/// Open an executable for `execve` and spawns, for streaming. In order:
///
/// 1. the file at `path` itself;
/// 2. for an applet-shaped name (`rhai`, `/bin/rhai`), the program of that
///    name in `/system/bin` ([`system_bin_name`]) — this must precede the
///    BusyBox alias, which would otherwise claim every plain name in a `bin`
///    directory;
/// 3. the BusyBox applet alias, and — when a `$PATH` lookup names a
///    directory LazyOS does not back with files — the basename resolved
///    through these same steps (its `/system/bin` program, else its alias,
///    else the file of that name). This is what lets `execvp("rhai")` find
///    `/system/bin/rhai` after trying `/usr/local/sbin`, `/usr/local/bin`,
///    `/bin` and `/usr/bin` (issue #515).
///
/// Each candidate must be a regular file the caller may read, as when the
/// whole file was read here.
pub(super) fn open_executable(path: &str) -> Result<VfsFile, FsError> {
    let id = Id::current();
    match VfsFile::abi(id, path) {
        Ok(file) => return Ok(file),
        Err(FsError::NotFound) => {}
        Err(error) => return Err(error),
    }
    // As it stands: `execve` has followed links already, before it checked the
    // file (`exepath::find`), and a native spawn follows none.
    if let Some(program) = system_bin_name(path) {
        match VfsFile::abi(id, &program) {
            Ok(file) => return Ok(file),
            Err(FsError::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    if applet_name(path).is_some() {
        if let Ok(busybox) = VfsFile::abi(id, fhs::bin::BUSYBOX) {
            return Ok(busybox);
        }
    }
    // The basename on its own, through every step above: a program at the
    // image root still outranks the BusyBox alias. `base` has no `/`, so this
    // recurses at most once.
    let base = path.rsplit('/').next().unwrap_or(path);
    if base != path && !base.is_empty() {
        open_executable(base)
    } else {
        Err(FsError::NotFound)
    }
}

/// Refuse a write-mode open of a fabricated entry (a synthetic directory or a
/// BusyBox applet alias): check the mount's write permission first (so a
/// denial is `EACCES`), then answer `EROFS` because there is no backing node.
fn write_open_denied(path: &str) -> u64 {
    match crate::fs::abi_check(Id::current(), path, vfs::WRITE) {
        Ok(_) | Err(FsError::NotFound) => {}
        Err(error) => return fs_err(error),
    }
    crate::serial_println!("fs: {path}: {}", FsError::ReadOnly.message());
    err(EROFS)
}

/// Open a directory as a snapshot of its `getdents64` stream.
fn open_dir_fd(path: &str, meta: Meta) -> u64 {
    match super::dirstream::dir_stream(path) {
        Ok(data) => open_snapshot(data, file_meta(meta, String::from(path), false, false)),
        Err(error) => fs_err(error),
    }
}

/// Open a file with the requested access mode. A file on a mount is read and
/// written through ([`crate::fs::abi_read_through`], issue #265); otherwise
/// it is snapshotted, and a writable snapshot records the backing path so
/// `write(2)` reaches the ABI VFS.
fn open_file_fd(id: Id, path: &str, meta: Meta, mode: Access, created: Option<Created>) -> u64 {
    open_file_as(
        id,
        path,
        meta,
        mode,
        created,
        crate::fs::abi_read_through(path),
    )
}

/// [`open_file_fd`] with the read-through decision made by the caller.
fn open_file_as(
    id: Id,
    path: &str,
    meta: Meta,
    mode: Access,
    created: Option<Created>,
    through: bool,
) -> u64 {
    if through {
        // Read and written in place; the open checks the access itself.
        let (read, write, append) = (mode.read, mode.write, mode.append);
        return open_vfs_fd(id, created, path, read, write, append);
    }
    let (writable, append) = (mode.write, mode.append);
    match load_file_as(id, path) {
        Ok(data) => open_snapshot(data, file_meta(meta, String::from(path), writable, append)),
        Err(error) => fs_err(error),
    }
}

/// Whether a task under a confined label (`ipc::confine`) may open the
/// fabricated device node `path`: the baseline devices (`/dev/null`, ...) and
/// whatever its rules name. Everyone else always may.
fn confined_device_ok(path: &str, flags: u64) -> bool {
    let id = Id::current();
    if !crate::ipc::confine::confined(id.label) {
        return true;
    }
    let access = if flags & O_ACCMODE != 0 {
        crate::ipc::confine::Access::Write
    } else {
        crate::ipc::confine::Access::Read
    };
    crate::ipc::confine::check_path(id.label, path, access).is_ok()
}

pub(super) use super::exepath::{real_exe_path, self_exe};
pub(super) use super::libpath::open_path;

/// Open a path through the ABI VFS (the copy-up overlay root and the shared
/// `/tmp` ramfs), plus the synthetic device nodes and BusyBox applet aliases,
/// as named: [`open_path`] adds the library alias. Honours `O_CREAT`,
/// `O_EXCL`, `O_TRUNC`, `O_APPEND`, and `O_DIRECTORY`. A FIFO is `fifo`'s.
pub(super) fn open_named(path: &str, flags: u64, mode: u64, fifo: fifos::Opener) -> u64 {
    // The device nodes below are named before the VFS is asked about
    // anything, so a confined label's rules are applied to them here.
    if path.starts_with("/dev/") && !confined_device_ok(path, flags) {
        return err(EPERM);
    }
    match path {
        "/dev/tty" => return super::tty::open_tty(),
        "/dev/console" | "/dev/tty0" | "/dev/tty1" => {
            return super::fd::fd_result(task::fd_open(Fd::Terminal));
        }
        "/dev/ptmx" | "/dev/pts/ptmx" => return super::tty::open_ptmx(),
        _ if DEVICES.contains(&path) => return open_device_fd(path),
        _ => {}
    }
    if let Some(index) = path.strip_prefix("/dev/pts/") {
        return super::tty::open_pts(index, flags);
    }

    let id = Id::current();
    let write_access = flags & O_ACCMODE != 0;
    let create = flags & O_CREAT != 0;
    let exclusive = flags & O_EXCL != 0;
    let truncate = flags & O_TRUNC != 0;
    let access = Access::from_flags(flags);
    let directory = flags & O_DIRECTORY != 0;
    // A missing mode argument (the legacy `open` dispatch and tests) defaults
    // to the usual 0o666; musl passes the caller's mode through `openat`.
    let mode = match (mode & 0o7777) as u16 {
        0 => 0o666,
        mode => mode,
    };

    let existing = match resolve(path) {
        Ok(Target::Node(meta)) => Some(meta),
        Ok(Target::Synthetic(meta)) => {
            // Fabricated entries cannot be created or written through.
            if write_access || truncate || create {
                return write_open_denied(path);
            }
            if directory && meta.kind != FileKind::Dir {
                return err(ENOTDIR);
            }
            return if meta.kind == FileKind::Dir {
                open_dir_fd(path, meta)
            } else if let Some(data) = super::procfs::contents(path) {
                open_snapshot(data, file_meta(meta, String::from(path), false, false))
            } else {
                // A fabricated name (an applet alias) has no node of its own
                // on the copy-up root or a ramfs: snapshot what it stands for.
                let through = crate::fs::abi_persistent(path);
                open_file_as(id, path, meta, Access::READ_ONLY, None, through)
            };
        }
        Err(FsError::NotFound) => None,
        Err(error) => return fs_err(error),
    };

    if let Some(meta) = existing {
        if create && exclusive {
            return err(EEXIST);
        }
        if directory && meta.kind != FileKind::Dir {
            return err(ENOTDIR);
        }
        // Kept by `O_NOFOLLOW`, or swapped in since the path was resolved.
        if meta.kind == FileKind::Symlink {
            return fs_err(FsError::Loop);
        }
        if meta.kind == FileKind::Dir {
            if write_access || truncate {
                return err(EISDIR);
            }
            return open_dir_fd(path, meta);
        }
        if meta.kind == FileKind::Fifo {
            return fifo(id, path, flags);
        }
        if write_access {
            if let Err(error) = crate::fs::abi_check(id, path, vfs::WRITE) {
                return fs_err(error);
            }
            if truncate {
                if let Err(error) = crate::fs::abi_truncate(id, path, 0) {
                    return fs_err(error);
                }
            }
        }
        return open_file_fd(id, path, meta, access, None);
    }

    if !create {
        return err(ENOENT);
    }
    let created = if directory {
        crate::fs::abi_mkdir(id, path, mode).map(|_| None)
    } else {
        crate::fs::abi_create_identified(id, path, mode).map(|(_, made)| Some(made))
    };
    let made = match created {
        Ok(made) => made,
        Err(error) => return fs_err(error),
    };
    match resolve(path) {
        Ok(Target::Node(meta)) => open_file_fd(id, path, meta, access, made),
        _ => err(ENOENT),
    }
}

pub(super) fn sys_openat(dirfd: u64, path: u64, flags: u64, mode: u64) -> u64 {
    let last = if flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL {
        Last::New // a link that is there is `EEXIST`, wherever it leads
    } else if flags & O_NOFOLLOW != 0 {
        Last::Keep
    } else {
        Last::Follow
    };
    match user_path(dirfd, path, last) {
        Ok(path) => open_path(&path, flags, mode),
        Err(code) => code,
    }
}
