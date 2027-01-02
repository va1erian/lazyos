//! `os.lazy.vfs.v1` (`idl/vfs.midl`): symbolic links, FIFOs (`fifo.rs`),
//! copies (`copy.rs`), extended attributes (`xattr.rs`) and what goes with them, for programs that speak Messenger instead of Linux calls.
//!
//! Every method is the same two steps as its Linux call, through the same
//! functions: [`fs::abi_follow`] turns the path into one without links, as the
//! caller, and the VFS operation then judges *that* path again
//! (docs/architecture/symlinks.md, rules 2 and 3). Nothing here decides who
//! may do what.

use alloc::string::String;
use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::{bad_reply, Caller, Fault};
use libmessenger::ParcelView;
use messenger_generated::os_lazy_vfs_v1 as wire;

use super::{encode, Request};
use crate::fs;
use crate::fs::vfs::{self, AttrRequest, FileKind, FsError, Id, Last, Meta};
use crate::process::fsops;

mod copy;
mod fifo;
mod xattr;

/// The registry name.
pub const NAME: &str = wire::SERVICE_NAME;
/// The interface id.
pub const INTERFACE: u64 = wire::INTERFACE_ID;

/// The id Linux reads as "leave it alone"; no user or group has it.
const NO_ID: u32 = u32::MAX;

/// Answer one request as the current task.
pub fn serve(parcel: &ParcelView<'_>) -> Vec<u8> {
    let reply = wire::dispatch(&mut Files, &Request(parcel));
    encode(&reply, || {
        bad_reply(parcel.header.interface_id, parcel.header.method)
    })
}

/// The interface's handler. It keeps nothing between calls.
struct Files;

impl wire::Server for Files {
    fn symlink(&mut self, _cx: &Caller, target: String, path: String) -> Result<(), Fault> {
        let id = caller()?;
        let place = follow(id, &path, Last::New)?;
        // `name/` asks for a directory, which a new link is not.
        if vfs::asks_dir(&path) {
            fs::abi_stat(id, &place).map_err(fault)?;
        }
        fs::abi_symlink(id, &target, &place)
            .map(|_| ())
            .map_err(fault)
    }

    fn read_link(&mut self, _cx: &Caller, path: String) -> Result<String, Fault> {
        let id = caller()?;
        let link = follow(id, &path, Last::Keep)?;
        fs::abi_read_link(id, &link).map_err(fault)
    }

    fn stat(
        &mut self,
        _cx: &Caller,
        path: String,
        follow_last: bool,
    ) -> Result<wire::NodeInfo, Fault> {
        let id = caller()?;
        let place = follow(id, &path, last(follow_last))?;
        fs::abi_stat(id, &place)
            .map(|meta| info(&meta))
            .map_err(fault)
    }

    fn real_path(&mut self, _cx: &Caller, path: String) -> Result<String, Fault> {
        let id = caller()?;
        let real = follow(id, &path, Last::Follow)?;
        fs::abi_stat(id, &real).map_err(fault)?;
        Ok(real)
    }

    fn set_owner(
        &mut self,
        _cx: &Caller,
        path: String,
        uid: Option<u32>,
        gid: Option<u32>,
    ) -> Result<(), Fault> {
        let id = caller()?;
        if uid == Some(NO_ID) || gid == Some(NO_ID) {
            return Err(Fault::errno(Errno::INVAL));
        }
        let place = follow(id, &path, Last::Keep)?;
        fs::abi_setattr(id, &place, AttrRequest::Owner { uid, gid })
            .map(|_| ())
            .map_err(fault)
    }

    fn make_fifo(&mut self, _cx: &Caller, path: String, mode: u32) -> Result<(), Fault> {
        fifo::make(&path, mode)
    }

    fn open_fifo(&mut self, _cx: &Caller, path: String, access: u32) -> Result<u32, Fault> {
        fifo::open(&path, access)
    }

    fn read_fifo(&mut self, _cx: &Caller, fd: u32, max: u32) -> Result<Vec<u8>, Fault> {
        fifo::read(fd, max)
    }

    fn write_fifo(&mut self, _cx: &Caller, fd: u32, data: Vec<u8>) -> Result<(), Fault> {
        fifo::write(fd, &data)
    }

    fn close_fifo(&mut self, _cx: &Caller, fd: u32) -> Result<(), Fault> {
        fifo::close(fd)
    }

    fn copy_range(
        &mut self,
        _cx: &Caller,
        source: String,
        source_at: u64,
        target: String,
        target_at: u64,
        length: u64,
    ) -> Result<u64, Fault> {
        copy::range(&source, source_at, &target, target_at, length)
    }

    fn get_attribute(
        &mut self,
        _cx: &Caller,
        path: String,
        name: String,
        follow_last: bool,
        offset: u32,
    ) -> Result<wire::GetAttributeReply, Fault> {
        xattr::get(&path, &name, follow_last, offset)
    }

    fn list_attributes(
        &mut self,
        _cx: &Caller,
        path: String,
        follow_last: bool,
        after: String,
    ) -> Result<Vec<String>, Fault> {
        xattr::list(&path, follow_last, &after)
    }

    fn set_attribute(
        &mut self,
        _cx: &Caller,
        path: String,
        name: String,
        value: Vec<u8>,
        mode: u32,
        follow_last: bool,
    ) -> Result<(), Fault> {
        xattr::set(&path, &name, &value, mode, follow_last)
    }

    fn remove_attribute(
        &mut self,
        _cx: &Caller,
        path: String,
        name: String,
        follow_last: bool,
    ) -> Result<(), Fault> {
        xattr::remove(&path, &name, follow_last)
    }
}

/// Who is asking. A task that serves a disk may not wait for a filesystem
/// that may be waiting for it, as in the native file calls.
pub(super) fn caller() -> Result<Id, Fault> {
    if fsops::provider_would_wait() {
        return Err(Fault::errno(Errno::AGAIN));
    }
    Ok(Id::current())
}

/// The link-free path that absolute `path` names, as `id` may look it up.
pub(super) fn follow(id: Id, path: &str, last: Last) -> Result<String, Fault> {
    if !path.starts_with('/') {
        return Err(Fault::refuse(Errno::INVAL, "the path must be absolute"));
    }
    if path.contains('\0') {
        return Err(Fault::errno(Errno::INVAL));
    }
    fs::abi_follow(id, "/", path, last).map_err(fault)
}

/// What becomes of a link in the last place.
pub(super) fn last(follow: bool) -> Last {
    if follow {
        Last::Follow
    } else {
        Last::Keep
    }
}

pub(super) fn fault(error: FsError) -> Fault {
    Fault::from_syscall(-fsops::errno_of(error))
}

fn info(meta: &Meta) -> wire::NodeInfo {
    let kind = match meta.kind {
        FileKind::File => wire::NODE_KIND_FILE,
        FileKind::Dir => wire::NODE_KIND_DIRECTORY,
        FileKind::Symlink => wire::NODE_KIND_SYMLINK,
        FileKind::Fifo => wire::NODE_KIND_FIFO,
    };
    wire::NodeInfo {
        kind,
        size: meta.size,
        mode: u32::from(meta.mode & 0o7777),
        uid: meta.uid,
        gid: meta.gid,
        links: meta.nlink,
        modified_unix: u64::try_from(meta.times.mtime).unwrap_or(0),
        ino: meta.ino,
    }
}
