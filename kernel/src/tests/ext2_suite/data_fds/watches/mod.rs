//! Being told of changes to files (docs/architecture/file-watches.md): the
//! `inotify` calls on the ext2 `/data` volume and the `/tmp` ramfs, changes made
//! through the native calls, `os.lazy.fswatch.v1`, and soaks.

use super::symlinks::{as_user, make, mkdir, rmdir, shared_dir, two, unlink, BASES};
use super::*;
use crate::fs::watch::{self, EVENTS_MAX, INSTANCES_MAX};

mod calls;
mod changes;
mod ends;
mod limits;
mod races;
mod service;
mod soak;
mod waiting;

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("linux_inotify_entries", changes::entries),
    ("linux_inotify_contents", changes::contents),
    ("linux_inotify_attributes", changes::attributes),
    ("linux_inotify_renames", changes::renames),
    ("linux_inotify_replaced", changes::replaced),
    ("linux_inotify_directory_moves", changes::directory_moves),
    ("linux_inotify_removed_open", changes::removed_open),
    ("linux_inotify_links", changes::links),
    ("linux_inotify_native_changes", changes::native),
    ("linux_inotify_failures_say_nothing", changes::failures),
    ("linux_inotify_masks", calls::masks),
    ("linux_inotify_refusals", calls::refusals),
    ("linux_inotify_bad_pointers", calls::bad_pointers),
    ("linux_inotify_reads", calls::reads),
    ("linux_inotify_descriptor", calls::descriptor),
    ("linux_inotify_permissions", calls::permissions),
    ("linux_inotify_overflow", limits::overflow),
    ("linux_inotify_long_names", limits::long_names),
    ("linux_inotify_shares", limits::shares),
    ("linux_inotify_moved_deeper", limits::moved_deeper),
    ("linux_inotify_opened_by_another_name", ends::other_names),
    (
        "linux_inotify_unlinked_at_the_limit",
        limits::unlinked_at_the_limit,
    ),
    ("linux_inotify_failed_replacement", ends::failed_replacement),
    ("linux_inotify_mounted_over", ends::mounted_over),
    ("linux_inotify_open_over_unmount", ends::open_over_unmount),
    ("linux_inotify_many_names", ends::many_names),
    ("linux_inotify_unmount", ends::unmount),
    ("linux_inotify_unmount_during_add", ends::unmount_during_add),
    ("linux_inotify_poll", waiting::poll),
    ("linux_inotify_reader_wakes", waiting::reader_wakes),
    (
        "linux_inotify_signal_before_read",
        waiting::signal_before_read,
    ),
    ("fswatch_service_methods", service::methods),
    ("fswatch_service_refusals", service::refusals),
    ("fswatch_service_waits", service::waits),
    ("linux_inotify_soak_changes", soak::changes),
    ("linux_inotify_soak_watchers", soak::watchers),
    (
        "linux_inotify_soak_add_against_renames",
        races::add_against_renames,
    ),
    ("fswatch_service_soak", soak::through_messenger),
];

const SYS_INIT: u64 = 253;
const SYS_ADD: u64 = 254;
const SYS_REMOVE: u64 = 255;
const SYS_INIT1: u64 = 294;
const SYS_LINK: u64 = 86;
const SYS_CHMOD: u64 = 90;
const SYS_FCHMOD: u64 = 91;
const SYS_CHOWN: u64 = 92;

const O_NONBLOCK: u64 = 0o4000;
const O_CLOEXEC: u64 = 0o2000000;
const EAGAIN: u64 = 11;
const ENOTDIR: u64 = 20;
const EMFILE: u64 = 24;

const ONLYDIR: u32 = 0x0100_0000;
const DONT_FOLLOW: u32 = 0x0200_0000;
const MASK_CREATE: u32 = 0x1000_0000;
const MASK_ADD: u32 = 0x2000_0000;
const ONESHOT: u32 = 0x8000_0000;
/// Changes of names and contents, without the noise of opening and reading.
const CHANGES: u32 =
    watch::ALL & !(watch::ACCESS | watch::OPEN | watch::CLOSE_WRITE | watch::CLOSE_NOWRITE);

/// One event as `read` gives it: watch, mask, cookie, name.
type Told = (i32, u32, u32, String);

/// A watcher that never waits.
fn watcher() -> Result<u64, String> {
    let fd = syscall(SYS_INIT1, O_NONBLOCK, 0, 0, 0);
    check!(fd < 64, "inotify_init1 returned {fd:#x}");
    Ok(fd)
}

fn add(fd: u64, path: &str, mask: u32) -> u64 {
    let path = cstr(path);
    syscall(SYS_ADD, fd, path.as_ptr() as u64, u64::from(mask), 0)
}

/// A watch that must come to be.
fn mark(fd: u64, path: &str, mask: u32) -> Result<i32, String> {
    let wd = add(fd, path, mask);
    check!(wd as i64 > 0, "inotify_add_watch({path}) returned {wd:#x}");
    Ok(wd as i32)
}

/// Every event that waits, by reads with room for `room` bytes.
fn told_by(fd: u64, room: usize) -> Result<Vec<Told>, String> {
    let mut all = Vec::new();
    loop {
        let bytes = match read(fd, room) {
            Ok(bytes) => bytes,
            Err(code) if code == errno(EAGAIN) => return Ok(all),
            Err(code) => return Err(format!("read returned {code:#x}")),
        };
        let mut rest = &bytes[..];
        while !rest.is_empty() {
            check!(rest.len() >= 16, "half an event: {rest:?}");
            let word = |at: usize| u32::from_ne_bytes([0, 1, 2, 3].map(|byte| rest[at + byte]));
            let end = 16 + word(12) as usize;
            check!(rest.len() >= end && end % 16 == 0, "half a name: {rest:?}");
            let name = &rest[16..end];
            let len = name.iter().position(|&byte| byte == 0);
            check!(len.is_some() || name.is_empty(), "no NUL: {name:?}");
            let name = String::from_utf8_lossy(&name[..len.unwrap_or(0)]).into_owned();
            all.push((word(0) as i32, word(4), word(8), name));
            rest = &rest[end..];
        }
    }
}

fn told(fd: u64) -> Result<Vec<Told>, String> {
    told_by(fd, 4096)
}

/// See that `fd` has exactly `want` to tell, cookies aside.
fn expect(fd: u64, what: &str, want: &[(i32, u32, &str)]) -> Result<(), String> {
    let got = told(fd)?;
    let same = got.len() == want.len()
        && got
            .iter()
            .zip(want)
            .all(|(got, want)| (got.0, got.1, &got.3[..]) == *want);
    check!(same, "{what}: {got:x?}, not {want:x?}");
    Ok(())
}

/// Run `body` on both filesystems, each in a directory `w` of its own, and see
/// that no watch outlives it.
fn on_both(body: impl Fn(&str) -> Result<(), String>) -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let dir = format!("{base}/w");
        mkdir(&dir)?;
        body(&dir).map_err(|error| format!("{base}: {error}"))?;
        nothing_left()?;
    }
    data.check_clean()
}

/// Nobody has a watcher or a watch.
fn nothing_left() -> Result<(), String> {
    for uid in [0, 1000, 1001] {
        let (share, marked) = watch::usage(uid);
        check!(
            share == watch::Share::default() && marked == 0,
            "user {uid} left {share:?}, and {marked} names"
        );
    }
    Ok(())
}
