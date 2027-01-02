//! Extended attributes (docs/architecture/xattrs.md) through the Linux calls
//! and `os.lazy.vfs.v1`, on the ext2 `/data` volume and the `/tmp` ramfs: what
//! is kept, who may read and change it, what is told, and soaks.

use super::symlinks::{as_user, make, mkdir, rmdir, shared_dir, tmp_usage, unlink, BASES};
use super::*;

mod calls;
mod rules;
mod service;
mod soak;
mod space;

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("linux_xattr_round_trip", calls::round_trip),
    ("linux_xattr_flags_and_names", calls::flags_and_names),
    ("linux_xattr_bad_buffers", calls::bad_buffers),
    ("linux_xattr_links", calls::links),
    ("linux_xattr_descriptors", calls::descriptors),
    ("linux_xattr_made_up_files", calls::made_up_files),
    ("linux_xattr_survives_remount", calls::survives_remount),
    ("linux_xattr_read_only_volume", calls::read_only_volume),
    ("linux_xattr_changes_are_told", calls::changes_are_told),
    ("linux_xattr_permissions", rules::permissions),
    ("linux_xattr_owners_of_names", rules::owners_of_names),
    ("linux_xattr_kinds_of_nodes", rules::kinds_of_nodes),
    ("linux_xattr_sticky_directory", rules::sticky_directory),
    ("linux_xattr_search_permission", rules::search_permission),
    ("linux_xattr_follows_the_file", space::follows_the_file),
    ("linux_xattr_full_block", space::full_block),
    ("fs_ramfs_xattr_charges", space::ramfs_charges),
    ("fs_ramfs_xattr_node_limit", space::ramfs_node_limit),
    ("fs_overlay_has_no_xattrs", space::overlay_has_none),
    ("vfs_service_xattr_methods", service::methods),
    ("vfs_service_xattr_refusals", service::refusals),
    ("vfs_service_xattr_as_its_caller", service::as_its_caller),
    ("linux_xattr_soak_changes", soak::changes),
    ("linux_xattr_soak_files", soak::files),
    ("vfs_service_xattr_soak", soak::service),
];

const SETXATTR: u64 = 188;
const LSETXATTR: u64 = 189;
const FSETXATTR: u64 = 190;
const GETXATTR: u64 = 191;
const LGETXATTR: u64 = 192;
const FGETXATTR: u64 = 193;
const LISTXATTR: u64 = 194;
const LLISTXATTR: u64 = 195;
const FLISTXATTR: u64 = 196;
const REMOVEXATTR: u64 = 197;
const LREMOVEXATTR: u64 = 198;
const FREMOVEXATTR: u64 = 199;
const SYS_CHMOD: u64 = 90;

const XATTR_CREATE: u64 = 1;
const XATTR_REPLACE: u64 = 2;

const EPERM: u64 = 1;
const E2BIG: u64 = 7;
const ERANGE: u64 = 34;
const ENODATA: u64 = 61;

/// The node a call is about: its path or its descriptor.
enum On<'a> {
    Path(&'a str),
    Link(&'a str),
    Fd(u64),
}

/// One of the calls in the form `on` asks for (`nr` is the one that follows
/// links; the other two are its neighbours).
fn call(nr: u64, on: &On<'_>, rest: [u64; 4]) -> u64 {
    let [a2, a3, a4, a5] = rest;
    let (nr, name) = match on {
        On::Path(path) => (nr, cstr(path)),
        On::Link(path) => (nr + 1, cstr(path)),
        On::Fd(fd) => {
            return process::linux::dispatch_args6_for_test(nr + 2, [*fd, a2, a3, a4, a5, 0])
        }
    };
    process::linux::dispatch_args6_for_test(nr, [name.as_ptr() as u64, a2, a3, a4, a5, 0])
}

fn set_on(on: &On<'_>, name: &str, value: &[u8], flags: u64) -> u64 {
    let (name, len) = (cstr(name), value.len() as u64);
    call(
        SETXATTR,
        on,
        [name.as_ptr() as u64, value.as_ptr() as u64, len, flags],
    )
}

fn set(path: &str, name: &str, value: &[u8]) -> u64 {
    set_on(&On::Path(path), name, value, 0)
}

/// The value, or the raw error return.
fn get_on(on: &On<'_>, name: &str) -> Result<Vec<u8>, u64> {
    let (name, mut buf) = (cstr(name), vec![0u8; 70_000]);
    let (out, room) = (buf.as_mut_ptr() as u64, buf.len() as u64);
    let got = call(GETXATTR, on, [name.as_ptr() as u64, out, room, 0]);
    if got > room {
        return Err(got);
    }
    buf.truncate(got as usize);
    Ok(buf)
}

fn get(path: &str, name: &str) -> Result<Vec<u8>, u64> {
    get_on(&On::Path(path), name)
}

/// The errno a read ends with; 0 when it gives a value.
fn why_not(path: &str, name: &str) -> u64 {
    get(path, name).map_or_else(|code| errno(code), |_| 0)
}

/// The names, sorted, or the raw error return.
fn list_on(on: &On<'_>) -> Result<Vec<String>, u64> {
    let mut buf = vec![0u8; 70_000];
    let (out, room) = (buf.as_mut_ptr() as u64, buf.len() as u64);
    let got = call(LISTXATTR, on, [out, room, 0, 0]);
    if got > room {
        return Err(got);
    }
    let text = String::from_utf8_lossy(&buf[..got as usize]).into_owned();
    let mut names: Vec<String> = text.split_terminator('\0').map(String::from).collect();
    names.sort();
    Ok(names)
}

fn list(path: &str) -> Result<Vec<String>, u64> {
    list_on(&On::Path(path))
}

fn remove_on(on: &On<'_>, name: &str) -> u64 {
    let name = cstr(name);
    call(REMOVEXATTR, on, [name.as_ptr() as u64, 0, 0, 0])
}

fn remove(path: &str, name: &str) -> u64 {
    remove_on(&On::Path(path), name)
}

/// Set one that must be accepted.
fn give(path: &str, name: &str, value: &[u8]) -> Result<(), String> {
    let ret = set(path, name, value);
    check!(ret == 0, "setxattr({path}, {name}) returned {ret:#x}");
    Ok(())
}

fn chmod(path: &str, mode: u64) -> Result<(), String> {
    check!(path_call(SYS_CHMOD, path, mode) == 0, "chmod {path}");
    Ok(())
}
