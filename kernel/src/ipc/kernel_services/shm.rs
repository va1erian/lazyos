//! `os.lazy.shm.v1` (`idl/shm.midl`): POSIX shared memory objects by name, for
//! programs that speak Messenger.
//!
//! An object is a file of the `/dev/shm` mount, which is all that `shm_open`
//! of a C library knows of it too. Every method is the matching file call on
//! that file, as the caller; nothing here decides who may do what. Bytes go
//! through an [`OpenFile`], as a descriptor's do, so they agree with what Linux
//! programs have mapped.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::{bad_reply, Caller, Fault};
use libmessenger::ParcelView;
use messenger_generated::os_lazy_shm_v1 as wire;

use super::vfs::{caller, fault};
use super::{encode, Request};
use crate::fs;
use crate::fs::hidden::is_reserved;
use crate::fs::openfile::OpenFile;
use crate::fs::vfs::{self, AttrRequest, FileKind, FsError};
use crate::latency::window::poll_point;

/// The registry name.
pub const NAME: &str = wire::SERVICE_NAME;
/// The interface id.
pub const INTERFACE: u64 = wire::INTERFACE_ID;

/// Most bytes one `Read` or `Write` moves: what fits the reply buffer of every
/// client library.
pub const TRANSFER_MAX: usize = 16 * 1024;
/// Most bytes the names of one `List` answer take, each counted with
/// [`NAME_COST`] for what goes around it.
const LIST_BYTES: usize = TRANSFER_MAX;
const NAME_COST: usize = 16;
/// Longest object name, as for any file.
const NAME_MAX: usize = 255;

/// Answer one request as the current task.
pub fn serve(parcel: &ParcelView<'_>) -> Vec<u8> {
    let reply = wire::dispatch(&mut Objects, &Request(parcel));
    encode(&reply, || {
        bad_reply(parcel.header.interface_id, parcel.header.method)
    })
}

/// The interface's handler. It keeps nothing between calls.
struct Objects;

impl wire::Server for Objects {
    fn create(&mut self, _cx: &Caller, name: String, mode: u32) -> Result<(), Fault> {
        let (id, path, mode) = (caller()?, path_of(&name)?, mode_of(mode, 0o777)?);
        fs::abi_create_identified(id, &path, mode)
            .map(|_| ())
            .map_err(fault)
    }

    fn list(&mut self, _cx: &Caller, after: String) -> Result<Vec<String>, Fault> {
        let entries = fs::abi_readdir(caller()?, fhs::mount::SHM).map_err(fault)?;
        poll_point();
        let mut names: Vec<String> = entries
            .into_iter()
            .filter(|entry| entry.kind == FileKind::File && entry.name > after)
            .map(|entry| entry.name)
            .filter(|name| !is_reserved(name))
            .collect();
        names.sort_unstable();
        poll_point();
        let mut room = LIST_BYTES;
        let fits = names.iter().take_while(|name| {
            let cost = name.len() + NAME_COST;
            let fits = cost <= room;
            room = room.saturating_sub(cost);
            fits
        });
        names.truncate(fits.count());
        Ok(names)
    }

    fn stat(&mut self, _cx: &Caller, name: String) -> Result<wire::ObjectInfo, Fault> {
        let meta = object(&name)?;
        Ok(wire::ObjectInfo {
            size: meta.size,
            mode: u32::from(meta.mode & 0o7777),
            uid: meta.uid,
            gid: meta.gid,
        })
    }

    fn resize(&mut self, _cx: &Caller, name: String, size: u64) -> Result<(), Fault> {
        open(&name, vfs::WRITE)?.truncate(size).map_err(fault)
    }

    fn read(
        &mut self,
        _cx: &Caller,
        name: String,
        offset: u64,
        length: u32,
    ) -> Result<Vec<u8>, Fault> {
        let want = length as usize;
        if want > TRANSFER_MAX {
            return Err(Fault::errno(Errno::INVAL));
        }
        let file = open(&name, vfs::READ)?;
        let size = file.stat().map_err(fault)?.size;
        let there = usize::try_from(size.saturating_sub(offset)).unwrap_or(usize::MAX);
        let mut data = fs::fallible::zeroed(want.min(there) as u64).map_err(fault)?;
        let got = file.read_at(offset, &mut data).map_err(fault)?;
        data.truncate(got);
        Ok(data)
    }

    fn write(
        &mut self,
        _cx: &Caller,
        name: String,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<u32, Fault> {
        if data.len() > TRANSFER_MAX {
            return Err(Fault::errno(Errno::INVAL));
        }
        let wrote = open(&name, vfs::WRITE)?
            .write_at(offset, &data)
            .map_err(fault)?;
        // At most `TRANSFER_MAX`.
        Ok(wrote as u32)
    }

    fn set_mode(&mut self, _cx: &Caller, name: String, mode: u32) -> Result<(), Fault> {
        let (id, path, mode) = (caller()?, path_of(&name)?, mode_of(mode, 0o7777)?);
        object(&name)?;
        fs::abi_setattr(id, &path, AttrRequest::Mode(mode))
            .map(|_| ())
            .map_err(fault)
    }

    fn remove(&mut self, _cx: &Caller, name: String) -> Result<(), Fault> {
        fs::abi_unlink(caller()?, &path_of(&name)?).map_err(fault)
    }
}

/// What is known of the object `name`; a directory somebody made is none.
fn object(name: &str) -> Result<vfs::Meta, Fault> {
    let meta = fs::abi_stat(caller()?, &path_of(name)?).map_err(fault)?;
    if meta.kind != FileKind::File {
        return Err(Fault::errno(Errno::INVAL));
    }
    Ok(meta)
}

/// The file behind `name`. One component, so nothing outside `/dev/shm` can
/// be meant, and not an object somebody removed, which stays under a reserved
/// name while a program has it open.
fn path_of(name: &str) -> Result<String, Fault> {
    let plain =
        !matches!(name, "" | "." | "..") && !name.contains(['/', '\0']) && !is_reserved(name);
    if !plain {
        return Err(Fault::refuse(Errno::INVAL, "not an object name"));
    }
    if name.len() > NAME_MAX {
        return Err(fault(FsError::NameTooLong));
    }
    Ok(format!("{}/{name}", fhs::mount::SHM))
}

fn mode_of(mode: u32, allowed: u16) -> Result<u16, Fault> {
    u16::try_from(mode)
        .ok()
        .filter(|mode| mode & !allowed == 0)
        .ok_or(Fault::errno(Errno::INVAL))
}

/// The object `name`, opened for `access` by the caller.
fn open(name: &str, access: u8) -> Result<Arc<OpenFile>, Fault> {
    let (id, path) = (caller()?, path_of(name)?);
    let (read, write) = (access & vfs::READ != 0, access & vfs::WRITE != 0);
    OpenFile::open_as(id, access, None, &path, read, write, false).map_err(fault)
}
