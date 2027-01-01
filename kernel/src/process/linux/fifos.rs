//! `mknod`/`mknodat`, and `open` of a FIFO (docs/architecture/fifos.md).

use alloc::string::String;

use crate::fs::vfs::{self, FsError, Id, Last};
use crate::ipc::confine;
use crate::ipc::fifo::{self, Ends, Error};

use super::cwd::{read_path, resolve_at, AT_FDCWD};
use super::errno::{err, fs_err, EINTR, EINVAL, EMFILE, ENFILE, ENOENT, ENXIO, EPERM};
use super::flags::{O_CLOEXEC, O_NONBLOCK, S_IFIFO, S_IFREG, S_IFSOCK};
use super::path::{synthetic_meta, O_ACCMODE, O_CREAT, O_WRONLY};

/// The open names a file and does not use it.
const O_PATH: u64 = 0o10000000;
const S_IFMT: u64 = 0o170000;
const S_IFBLK: u64 = 0o060000;
const S_IFCHR: u64 = 0o020000;
const S_IFDIR: u64 = 0o040000;

/// What `mknod` is asked to make.
enum Wanted {
    File,
    Fifo,
}

/// The node type in `mode`. Device nodes are refused to everybody: a device
/// is reached through the service that owns it. Sockets are named by `bind`.
fn wanted(mode: u64) -> Result<Wanted, u64> {
    match mode & S_IFMT {
        0 => Ok(Wanted::File),
        kind if kind == u64::from(S_IFREG) => Ok(Wanted::File),
        kind if kind == u64::from(S_IFIFO) => Ok(Wanted::Fifo),
        S_IFCHR | S_IFBLK | S_IFDIR => Err(err(EPERM)),
        kind if kind == u64::from(S_IFSOCK) => Err(err(EPERM)),
        _ => Err(err(EINVAL)),
    }
}

/// `mknod(path, mode, dev)`, which `mkfifo` is made of.
pub(super) fn sys_mknod(path: u64, mode: u64) -> u64 {
    sys_mknodat(AT_FDCWD, path, mode)
}

/// `mknodat(dirfd, path, mode, dev)`. The device number says nothing about
/// the two kinds of node there are.
pub(super) fn sys_mknodat(dirfd: u64, path: u64, mode: u64) -> u64 {
    match make_node(dirfd, path, mode) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

fn make_node(dirfd: u64, path: u64, mode: u64) -> Result<(), u64> {
    let raw = read_path(path)?;
    if raw.is_empty() {
        return Err(err(ENOENT));
    }
    let wanted = wanted(mode)?;
    let path = resolve_at(dirfd, &raw, Last::New)?;
    let id = Id::current();
    // A fabricated name (`/dev/null`, an applet) is taken, and is in no
    // filesystem that would say so.
    let in_sight = !confine::confined(id.label) || confine::sees(id.label, &path);
    if in_sight && synthetic_meta(&path).is_some() {
        return Err(fs_err(FsError::Exists));
    }
    // `name/` asks for a directory, which neither kind is.
    if vfs::asks_dir(&raw) {
        crate::fs::abi_stat(id, &path).map_err(fs_err)?;
    }
    let mode = (mode & 0o7777) as u16;
    let made = match wanted {
        Wanted::File => crate::fs::abi_create(id, &path, mode),
        Wanted::Fifo => crate::fs::abi_mkfifo(id, &path, mode),
    };
    made.map(drop).map_err(fs_err)
}

/// What `open_named` does with a FIFO: [`open`], or the WASI calls' refusal.
pub(super) type Opener = fn(Id, &str, u64) -> u64;

/// The `open` of a FIFO found at `path`. What `O_TRUNC` and `O_APPEND` ask
/// for means nothing here and is let be, as on Linux.
/// `O_PATH` takes neither end: a handle to ask about the node, which nobody
/// at the other side notices.
pub(super) fn open(id: Id, path: &str, flags: u64) -> u64 {
    match open_as(id, path, flags) {
        Ok(fd) => fd as u64,
        Err(code) => code,
    }
}

fn open_as(id: Id, path: &str, flags: u64) -> Result<usize, u64> {
    let use_it = flags & O_PATH == 0;
    let read = use_it && flags & O_ACCMODE != O_WRONLY;
    let write = use_it && flags & O_ACCMODE != 0;
    let bits = [(read, vfs::READ), (write, vfs::WRITE)];
    let mask = bits.iter().filter(|(on, _)| *on).map(|(_, bit)| bit).sum();
    let may_create = use_it && flags & O_CREAT != 0;
    let (node, meta) = crate::fs::abi_open_fifo(id, path, mask, may_create).map_err(fs_err)?;
    fifo::open_fd(
        node,
        meta,
        String::from(path),
        Ends { read, write },
        flags & O_NONBLOCK != 0,
        // A program started meanwhile must not keep an end open.
        flags & O_CLOEXEC != 0,
    )
    .map_err(|error| {
        err(match error {
            Error::NoReader => ENXIO,
            Error::Interrupted => EINTR,
            Error::TooMany => ENFILE,
            Error::NoDescriptor => EMFILE,
        })
    })
}
