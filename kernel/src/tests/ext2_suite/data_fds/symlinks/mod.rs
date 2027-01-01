//! Symbolic links (docs/architecture/symlinks.md) through the Linux calls,
//! the native file calls and `os.lazy.vfs.v1`, on the ext2 `/data` volume and
//! the `/tmp` ramfs: what a link is, how a path through links resolves, whose
//! links are followed, what never follows one, and soaks.

use super::*;

mod names;
mod native;
mod paths;
mod service;
mod soak;
mod trust;

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("linux_symlink_is_a_node", names::link_is_a_node),
    ("linux_symlink_refusals", names::refusals),
    ("linux_symlink_names_not_targets", names::names_not_targets),
    ("linux_symlink_attributes", names::attributes),
    ("linux_symlink_survives_remount", names::survives_remount),
    ("linux_symlink_read_only_volume", names::read_only_volume),
    ("linux_symlink_directory_entries", names::directory_entries),
    ("linux_symlink_open_flags", paths::open_flags),
    ("linux_symlink_create_through", paths::create_through),
    ("linux_symlink_directories", paths::directories),
    ("linux_symlink_dot_dot", paths::dot_dot_leaves_the_target),
    ("linux_symlink_trailing_slash", paths::trailing_slash),
    ("linux_symlink_loops", paths::loops_and_depth),
    ("linux_symlink_long_paths", paths::long_paths),
    ("linux_symlink_across_mounts", paths::across_mounts),
    ("linux_symlink_linkat", paths::linkat_follows_on_request),
    ("fs_symlink_may_follow_rule", trust::may_follow_table),
    ("linux_symlink_sticky_directory", trust::sticky_directory),
    ("linux_symlink_system_identities", trust::system_identities),
    (
        "linux_symlink_both_ends_judged",
        trust::both_ends_are_judged,
    ),
    (
        "linux_symlink_dot_dot_tells_nothing",
        trust::dot_dot_tells_nothing,
    ),
    ("linux_symlink_renaming", trust::renaming_is_the_owners),
    ("linux_symlink_work_is_bounded", paths::work_is_bounded),
    ("linux_symlink_dirfd_is_an_int", paths::dirfd_is_an_int),
    ("linux_symlink_empty_path", paths::the_empty_path),
    ("linux_symlink_swap_fails_closed", trust::swap_fails_closed),
    ("native_symlink_never_followed", native::never_followed),
    ("fs_vfs_never_follows", native::vfs_never_follows),
    ("fs_ramfs_symlink_charges", native::ramfs_charges),
    ("vfs_service_methods", service::methods),
    ("vfs_service_refusals", service::refusals),
    (
        "vfs_service_acts_as_its_caller",
        service::acts_as_its_caller,
    ),
    ("linux_symlink_soak_cycles", soak::cycles),
    ("linux_symlink_soak_swaps", soak::swaps),
    ("vfs_service_soak", soak::service),
];

const SYS_STAT: u64 = 4;
const SYS_LSTAT: u64 = 6;
const SYS_CHDIR: u64 = 80;
const SYS_RENAME: u64 = 82;
const SYS_RMDIR: u64 = 84;
const SYS_LINK: u64 = 86;
const SYS_SYMLINK: u64 = 88;
const SYS_READLINK: u64 = 89;
const SYS_CHMOD: u64 = 90;
const SYS_CHOWN: u64 = 92;
const SYS_LCHOWN: u64 = 94;
const SYS_LINKAT: u64 = 265;
const SYS_FACCESSAT2: u64 = 439;

const EPERM: u64 = 1;
const ENOTDIR: u64 = 20;
const ENAMETOOLONG: u64 = 36;
const ELOOP: u64 = 40;

const O_EXCL: u64 = 0o200;
const O_DIRECTORY: u64 = 0o200000;
const O_NOFOLLOW: u64 = 0o400000;

const S_IFMT: u32 = 0o170000;
const S_IFLNK: u32 = 0o120000;
const S_IFREG: u32 = 0o100000;

/// The two kinds of filesystem that hold links.
pub(super) const BASES: [&str; 2] = ["/data", "/tmp"];

/// A call taking two paths.
pub(super) fn two(nr: u64, first: &str, second: &str) -> u64 {
    let (first, second) = (cstr(first), cstr(second));
    syscall(nr, first.as_ptr() as u64, second.as_ptr() as u64, 0, 0)
}

fn symlink(target: &str, path: &str) -> u64 {
    two(SYS_SYMLINK, target, path)
}

/// Make a link that must work.
pub(super) fn make(target: &str, path: &str) -> Result<(), String> {
    let ret = symlink(target, path);
    check!(ret == 0, "symlink({target}, {path}) returned {ret:#x}");
    Ok(())
}

pub(super) fn unlink(path: &str) -> Result<(), String> {
    let ret = path_call(SYS_UNLINK, path, 0);
    check!(ret == 0, "unlink({path}) returned {ret:#x}");
    Ok(())
}

pub(super) fn mkdir(path: &str) -> Result<(), String> {
    let ret = path_call(SYS_MKDIR, path, 0o755);
    check!(ret == 0, "mkdir({path}) returned {ret:#x}");
    Ok(())
}

pub(super) fn rmdir(path: &str) -> Result<(), String> {
    let ret = path_call(SYS_RMDIR, path, 0);
    check!(ret == 0, "rmdir({path}) returned {ret:#x}");
    Ok(())
}

/// The target, or the raw error return.
fn readlink(path: &str) -> Result<String, u64> {
    let mut buf = vec![0u8; 4200];
    let name = cstr(path);
    let got = syscall(
        SYS_READLINK,
        name.as_ptr() as u64,
        buf.as_mut_ptr() as u64,
        buf.len() as u64,
        0,
    );
    if got > buf.len() as u64 {
        return Err(got);
    }
    buf.truncate(got as usize);
    String::from_utf8(buf).map_err(|_| u64::MAX)
}

/// What the stat family says of a path.
#[derive(Debug, PartialEq)]
pub(super) struct Node {
    pub(super) ino: u64,
    pub(super) mode: u32,
    pub(super) uid: u32,
    pub(super) size: u64,
}

fn stat_call(nr: u64, path: &str) -> Result<Node, u64> {
    let mut stat = [0u8; 144];
    match path_call(nr, path, stat.as_mut_ptr() as u64) {
        0 => {}
        code => return Err(code),
    }
    let word = |at: usize| {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&stat[at..at + 8]);
        u64::from_le_bytes(bytes)
    };
    Ok(Node {
        ino: word(8),
        mode: word(24) as u32,
        uid: (word(24) >> 32) as u32,
        size: word(48),
    })
}

pub(super) fn stat(path: &str) -> Result<Node, u64> {
    stat_call(SYS_STAT, path)
}

fn lstat(path: &str) -> Result<Node, u64> {
    stat_call(SYS_LSTAT, path)
}

/// The failure of `open`, after closing a descriptor it should not have given.
pub(super) fn open_error(path: &str, flags: u64) -> u64 {
    let fd = open(path, flags);
    if fd < 64 {
        close(fd);
        return 0;
    }
    fd
}

pub(super) fn as_user(cred: Cred) {
    credentials::set(task::current(), cred);
}

/// A directory anybody may write, sticky or not.
pub(super) fn shared_dir(path: &str, mode: u64) -> Result<(), String> {
    mkdir(path)?;
    let ret = path_call(SYS_CHMOD, path, mode);
    check!(ret == 0, "chmod({path}) returned {ret:#x}");
    Ok(())
}

/// Free nodes and blocks of the `/tmp` ramfs.
pub(super) fn tmp_usage() -> Result<(u64, u64), String> {
    let stat = crate::fs::abi_statfs(Id::ROOT, "/tmp").map_err(fs_error)?;
    Ok((stat.files_free, stat.blocks_free))
}
