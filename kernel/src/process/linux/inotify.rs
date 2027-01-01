//! `inotify` (253-255, 294): a descriptor ([`Fd::Watch`]) of the watcher object
//! `os.lazy.fswatch.v1` serves too ([`crate::fs::watch`]).

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::fs::vfs::{Id, Last};
use crate::fs::watch::{Add, Error, Event, Wait, Watcher, ALL};
use crate::task::{self, Fd};
use crate::user_ptr;

use super::cwd::{user_path, AT_FDCWD};
use super::errno::*;
use super::flags::{O_CLOEXEC, O_NONBLOCK};

const IN_ONLYDIR: u32 = 0x0100_0000;
const IN_DONT_FOLLOW: u32 = 0x0200_0000;
/// Changes to an entry after it was removed are never told, asked or not.
const IN_EXCL_UNLINK: u32 = 0x0400_0000;
const IN_MASK_CREATE: u32 = 0x1000_0000;
const IN_MASK_ADD: u32 = 0x2000_0000;
const IN_ONESHOT: u32 = 0x8000_0000;
/// What asks for something; a mask with none of these is refused.
const ASKS: u32 = ALL
    | crate::fs::watch::UNMOUNT
    | crate::fs::watch::OVERFLOW
    | crate::fs::watch::IGNORED
    | IN_ONLYDIR
    | IN_DONT_FOLLOW
    | IN_EXCL_UNLINK
    | IN_MASK_CREATE
    | IN_MASK_ADD
    | crate::fs::watch::IS_DIR
    | IN_ONESHOT;

/// `struct inotify_event` without its name, which is padded to a multiple of
/// the same size.
const HEADER: usize = 16;
/// Most bytes one `read` stages.
const READ_MAX: usize = 64 * 1024;
/// What the largest event takes: a name has 255 bytes.
const EVENT_MAX: usize = HEADER + 256;

fn refused(error: Error) -> u64 {
    err(match error {
        Error::File(error) => return fs_err(error),
        Error::Invalid | Error::TooSmall => EINVAL,
        Error::Exists => EEXIST,
        Error::TooMany => ENOSPC,
        Error::WouldBlock => EAGAIN,
        Error::TimedOut => ETIMEDOUT,
        Error::Interrupted => EINTR,
    })
}

/// `inotify_init()`.
pub(super) fn sys_inotify_init() -> u64 {
    sys_inotify_init1(0)
}

/// `inotify_init1(flags)`.
pub(super) fn sys_inotify_init1(flags: u64) -> u64 {
    if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
        return err(EINVAL);
    }
    let Ok(watcher) = Watcher::open(Id::current()) else {
        return err(EMFILE);
    };
    watcher.set_nonblock(flags & O_NONBLOCK != 0);
    let Some(fd) = task::fd_open(Fd::Watch { watcher }) else {
        return err(EMFILE);
    };
    if flags & O_CLOEXEC != 0 {
        task::fd_set_cloexec(fd, true);
    }
    fd as u64
}

/// The watcher behind `fd`; `EINVAL` for any other descriptor.
fn watcher_of(fd: u64) -> Result<Arc<Watcher>, u64> {
    match task::fd_clone(fd as u32 as usize) {
        Some(Fd::Watch { ref watcher }) => Ok(Arc::clone(watcher)),
        None | Some(Fd::Closed) => Err(err(EBADF)),
        _ => Err(err(EINVAL)),
    }
}

/// `inotify_add_watch(fd, path, mask)`.
pub(super) fn sys_inotify_add_watch(fd: u64, path: u64, mask: u64) -> u64 {
    add_watch(fd, path, mask as u32).unwrap_or_else(|code| code)
}

fn add_watch(fd: u64, path: u64, mask: u32) -> Result<u64, u64> {
    let both = IN_MASK_ADD | IN_MASK_CREATE;
    if mask & ASKS == 0 || mask & both == both {
        return Err(err(EINVAL));
    }
    let watcher = watcher_of(fd)?;
    let last = if mask & IN_DONT_FOLLOW != 0 {
        Last::Keep
    } else {
        Last::Follow
    };
    let path = user_path(AT_FDCWD, path, last)?;
    let add = Add {
        mask: mask & ALL,
        once: mask & IN_ONESHOT != 0,
        add: mask & IN_MASK_ADD != 0,
        fresh: mask & IN_MASK_CREATE != 0,
        only_dir: mask & IN_ONLYDIR != 0,
    };
    let watch = watcher.add(Id::current(), &path, add).map_err(refused)?;
    Ok(watch as u64)
}

/// `inotify_rm_watch(fd, wd)`.
pub(super) fn sys_inotify_rm_watch(fd: u64, watch: u64) -> u64 {
    let watcher = match watcher_of(fd) {
        Ok(watcher) => watcher,
        Err(code) => return code,
    };
    watcher.remove(watch as i32).map_or_else(refused, |()| 0)
}

/// What the name of `event` takes: with at least one NUL, or nothing.
fn name_room(event: &Event) -> usize {
    match event.name.len() {
        0 => 0,
        len => (len + 1).next_multiple_of(HEADER),
    }
}

/// `read`: as many whole events as fit, and at least one.
pub(super) fn read(fd: u64, ptr: u64, len: u64) -> u64 {
    let watcher = match watcher_of(fd) {
        Ok(watcher) => watcher,
        Err(code) => return code,
    };
    let wait = if watcher.nonblock() {
        Wait::No
    } else {
        Wait::Forever
    };
    // Looked at first, as an event taken for a bad buffer is lost. A buffer that
    // is there in part only still takes one event.
    let mut room = usize::try_from(len).unwrap_or(READ_MAX).min(READ_MAX);
    if user_ptr::try_access(ptr, room, true).is_err() {
        room = room.min(EVENT_MAX);
        if user_ptr::try_access(ptr, room, true).is_err() {
            return err(EFAULT);
        }
    }
    let fits = |event: &Event| {
        let left = room.checked_sub(HEADER + name_room(event));
        room = left.unwrap_or(room);
        left.is_some()
    };
    let events = match watcher.read(wait, fits) {
        Ok(events) => events,
        Err(error) => return refused(error),
    };
    let mut bytes = Vec::new();
    for event in &events {
        put(&mut bytes, event);
    }
    match user_ptr::try_copy_to(ptr, &bytes) {
        Ok(()) => bytes.len() as u64,
        Err(_) => err(EFAULT),
    }
}

/// One `struct inotify_event`.
fn put(bytes: &mut Vec<u8>, event: &Event) {
    let name = name_room(event);
    bytes.extend(event.watch.to_ne_bytes());
    for word in [event.kind, event.cookie, name as u32] {
        bytes.extend(word.to_ne_bytes());
    }
    let end = bytes.len() + name;
    bytes.extend(event.name.as_bytes());
    bytes.resize(end, 0);
}

/// `FIONREAD`: what the events that wait would take.
pub(super) fn queued(fd: u64) -> Option<usize> {
    let mut total = 0;
    let watcher = watcher_of(fd).ok()?;
    watcher.look(|event| total += HEADER + name_room(event));
    Some(total)
}
