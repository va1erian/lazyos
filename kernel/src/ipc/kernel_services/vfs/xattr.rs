//! The extended-attribute methods (docs/architecture/xattrs.md): what the
//! `xattr` calls do for a Linux program, through the same functions.

use alloc::string::String;
use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::Fault;
use messenger_generated::os_lazy_vfs_v1 as wire;

use super::{caller, fault, follow, last};
use crate::fs;
use crate::fs::vfs::{FsError, Id, Reach, XattrMode, XATTR_VALUE_MAX};
use crate::ipc::kernel_services::{first_names, PART_MAX};

pub(super) fn get(
    path: &str,
    name: &str,
    follow_last: bool,
    offset: u32,
) -> Result<wire::GetAttributeReply, Fault> {
    let (id, place) = place(path, follow_last)?;
    let mut value = fs::abi_get_xattr(id, &place, Reach::Name, name).map_err(refusal)?;
    // No value is over `XATTR_VALUE_MAX`.
    let length = value.len() as u32;
    value.drain(..length.min(offset) as usize);
    value.truncate(PART_MAX);
    Ok(wire::GetAttributeReply { value, length })
}

pub(super) fn list(path: &str, follow_last: bool, after: &str) -> Result<Vec<String>, Fault> {
    let (id, place) = place(path, follow_last)?;
    let mut names = fs::abi_list_xattrs(id, &place, Reach::Name).map_err(refusal)?;
    names.retain(|name| name.as_str() > after);
    Ok(first_names(names))
}

pub(super) fn set(
    path: &str,
    name: &str,
    value: &[u8],
    mode: u32,
    follow_last: bool,
) -> Result<(), Fault> {
    let mode = match mode {
        wire::ATTRIBUTE_MODE_ANY => XattrMode::Any,
        wire::ATTRIBUTE_MODE_CREATE => XattrMode::Create,
        wire::ATTRIBUTE_MODE_REPLACE => XattrMode::Replace,
        _ => return Err(Fault::errno(Errno::INVAL)),
    };
    if value.len() > XATTR_VALUE_MAX {
        return Err(Fault::errno(Errno::TOOBIG));
    }
    let (id, place) = place(path, follow_last)?;
    fs::abi_set_xattr(id, &place, Reach::Name, name, value, mode).map_err(refusal)
}

pub(super) fn remove(path: &str, name: &str, follow_last: bool) -> Result<(), Fault> {
    let (id, place) = place(path, follow_last)?;
    fs::abi_remove_xattr(id, &place, Reach::Name, name).map_err(refusal)
}

/// Who asks, and the link-free path of the node they mean.
fn place(path: &str, follow_last: bool) -> Result<(Id, String), Fault> {
    let id = caller()?;
    Ok((id, follow(id, path, last(follow_last))?))
}

/// [`fault`], but a filesystem without attributes has the method and not the
/// means.
fn refusal(error: FsError) -> Fault {
    match error {
        FsError::NotSupported => Fault::errno(Errno::NOTSUP),
        other => fault(other),
    }
}
