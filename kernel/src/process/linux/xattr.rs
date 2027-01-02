//! Extended-attribute syscalls: `getxattr`, `setxattr`, `listxattr`,
//! `removexattr` and the `l` and `f` form of each.
//!
//! This module decodes the arguments and the twelve ways to name a node; who
//! may do what is in `fs/vfs/xattr.rs`, and the Messenger file service
//! (`ipc/kernel_services/vfs/xattr.rs`) goes through the same functions. What
//! the kernel makes up (`/proc`, `/dev`) has no attributes and takes none.

use alloc::string::String;
use alloc::vec::Vec;

use crate::fs;
use crate::fs::vfs::{self, FsError, Id, Last, Reach, XattrMode, XATTR_NAME_MAX, XATTR_VALUE_MAX};
use crate::task::{self, FdKind};
use crate::user_ptr::{self, CStrError, ReadVecError};

use super::cwd::{user_path, AT_FDCWD};
use super::errno::{err, fs_err, E2BIG, EBADF, EFAULT, EINVAL, ENOENT, ENOMEM, EOPNOTSUPP, ERANGE};
use super::fd::fd_meta_get;
use super::path::synthetic_meta;
use super::vfsfd;

/// `setxattr` flags: only make a new attribute, or only change one.
const XATTR_CREATE: u64 = 1;
const XATTR_REPLACE: u64 = 2;

/// How a call names its node, as the syscall table says it.
#[derive(Clone, Copy)]
pub(super) enum Node {
    /// A path, a link in the last place followed.
    Path(u64),
    /// A path, of a link itself.
    Link(u64),
    Fd(u64),
}

/// The node a call names.
enum Target {
    File(String, Reach),
    /// Nothing a filesystem keeps: a pipe, a socket, a made-up file.
    Other,
}

/// `getxattr(node, name, buf, size)`.
pub(super) fn sys_getxattr(node: Node, name: u64, buf: u64, size: u64) -> u64 {
    let (name, target) = match (read_name(name), target_of(node)) {
        (Ok(name), Ok(target)) => (name, target),
        (Err(code), _) | (_, Err(code)) => return code,
    };
    let id = Id::current();
    let value = match &target {
        Target::File(path, reach) => fs::abi_get_xattr(id, path, *reach, &name),
        Target::Other => Err(vfs::without_node(id, &name, false)),
    };
    match value {
        Ok(value) => answer(&value, buf, size),
        Err(error) => refusal(error),
    }
}

/// `listxattr(node, buf, size)`: the names, each with its NUL.
pub(super) fn sys_listxattr(node: Node, buf: u64, size: u64) -> u64 {
    let names = match target_of(node) {
        Ok(Target::File(path, reach)) => fs::abi_list_xattrs(Id::current(), &path, reach),
        Ok(Target::Other) => Ok(Vec::new()),
        Err(code) => return code,
    };
    let names = match names {
        Ok(names) => names,
        Err(error) => return refusal(error),
    };
    let mut list = Vec::new();
    if list
        .try_reserve_exact(names.iter().map(|name| name.len() + 1).sum())
        .is_err()
    {
        return err(ENOMEM);
    }
    for name in &names {
        list.extend_from_slice(name.as_bytes());
        list.push(0);
    }
    answer(&list, buf, size)
}

/// `setxattr(node, name, value, size, flags)`.
pub(super) fn sys_setxattr(node: Node, name: u64, value: u64, size: u64, flags: u64) -> u64 {
    let mode = match flags as u32 as u64 {
        0 => XattrMode::Any,
        XATTR_CREATE => XattrMode::Create,
        XATTR_REPLACE => XattrMode::Replace,
        // Both together ask for what cannot be.
        _ => return err(EINVAL),
    };
    let name = match read_name(name) {
        Ok(name) => name,
        Err(code) => return code,
    };
    let value = match usize::try_from(size) {
        Ok(size) if size <= XATTR_VALUE_MAX => match user_ptr::try_read_vec(value, size) {
            Ok(value) => value,
            Err(ReadVecError::Fault) => return err(EFAULT),
            Err(_) => return err(ENOMEM),
        },
        _ => return err(E2BIG),
    };
    change(node, &name, |id, path, reach| {
        fs::abi_set_xattr(id, path, reach, &name, &value, mode)
    })
}

/// `removexattr(node, name)`.
pub(super) fn sys_removexattr(node: Node, name: u64) -> u64 {
    match read_name(name) {
        Ok(name) => change(node, &name, |id, path, reach| {
            fs::abi_remove_xattr(id, path, reach, &name)
        }),
        Err(code) => code,
    }
}

/// Run `op` on the node and tell the watchers of a file that is open.
fn change(node: Node, name: &str, op: impl FnOnce(Id, &str, Reach) -> Result<(), FsError>) -> u64 {
    let id = Id::current();
    let (path, reach) = match target_of(node) {
        Ok(Target::File(path, reach)) => (path, reach),
        Ok(Target::Other) => return refusal(vfs::without_node(id, name, true)),
        Err(code) => return code,
    };
    if let Err(error) = op(id, &path, reach) {
        return refusal(error);
    }
    if let Node::Fd(fd) = node {
        match task::fd_kind(fd as usize) {
            FdKind::Vfs => {
                vfsfd::with_file(fd, |file| {
                    file.tell(fs::watch::ATTRIB);
                    0
                });
            }
            _ => fs::watch::attributes(&path),
        }
    }
    0
}

/// Find the node a call names.
fn target_of(node: Node) -> Result<Target, u64> {
    let path = match node {
        Node::Path(path) => user_path(AT_FDCWD, path, Last::Follow)?,
        Node::Link(path) => user_path(AT_FDCWD, path, Last::Keep)?,
        Node::Fd(fd) => return open_target(fd),
    };
    // A made-up name is in no filesystem, unless one has the same.
    let id = Id::current();
    match fs::abi_stat(id, &path) {
        Err(FsError::NotFound) if synthetic_meta(&path).is_some() => Ok(Target::Other),
        Err(error) => Err(fs_err(error)),
        Ok(_) => Ok(Target::File(path, Reach::Name)),
    }
}

/// The node behind a descriptor, by the name it has now. One whose name went
/// while the file kept another cannot be found by it (`ENOENT`).
fn open_target(fd: u64) -> Result<Target, u64> {
    let path = match task::fd_kind(fd as usize) {
        FdKind::Closed => return Err(err(EBADF)),
        FdKind::Vfs => {
            let mut path = String::new();
            vfsfd::with_file(fd, |file| {
                path = file.path();
                0
            });
            path
        }
        FdKind::File => match fd_meta_get(fd as usize).and_then(|meta| meta.path) {
            Some(path) if synthetic_meta(&path).is_none() => path,
            _ => return Ok(Target::Other),
        },
        _ => return Ok(Target::Other),
    };
    if path.is_empty() {
        return Err(err(ENOENT));
    }
    Ok(Target::File(path, Reach::Open))
}

/// Read an attribute's name: an empty or an overlong one is `ERANGE`, and one
/// that is not UTF-8 is none a filesystem here holds.
fn read_name(ptr: u64) -> Result<String, u64> {
    match user_ptr::try_cstr(ptr, XATTR_NAME_MAX + 1) {
        Ok(bytes) if bytes.is_empty() => Err(err(ERANGE)),
        Ok(bytes) => String::from_utf8(bytes).map_err(|_| err(EOPNOTSUPP)),
        Err(CStrError::Fault) => Err(err(EFAULT)),
        Err(CStrError::Unterminated) => Err(err(ERANGE)),
    }
}

/// Hand `data` to the caller's buffer and return its length, which is all a
/// buffer of no bytes asks for.
fn answer(data: &[u8], buf: u64, size: u64) -> u64 {
    if size == 0 {
        return data.len() as u64;
    }
    if data.len() as u64 > size {
        return err(ERANGE);
    }
    match user_ptr::try_copy_to(buf, data) {
        Ok(()) => data.len() as u64,
        Err(_) => err(EFAULT),
    }
}

/// [`fs_err`], but a filesystem without attributes has the call and not the
/// means: `EOPNOTSUPP`, which programs take for "this file has none".
fn refusal(error: FsError) -> u64 {
    match error {
        FsError::NotSupported => err(EOPNOTSUPP),
        other => fs_err(other),
    }
}
