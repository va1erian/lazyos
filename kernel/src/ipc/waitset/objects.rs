//! The handle side of notification objects and wait sets: what the calling
//! task's handles name, the rights each op needs, and the errno it fails
//! with (the `messenger` ops in `ipc::syscalls::waitop`).

use alloc::vec::Vec;

use super::kernel::{self as doorbells, Kind};
use super::wait::{self, Ready, WaitError};
use super::{Error, Source};
use crate::ipc::handles::{self, rights, HandleEntry, HandleKind};
use crate::ipc::notify;
use crate::ipc::syscalls::errno;
use crate::task;

/// A handle of `kind` in the caller's table with every right in `need`.
fn entry(handle: u64, kind: HandleKind, need: u32) -> Result<HandleEntry, i64> {
    let entry = handles::get(handle).map_err(|_| errno::ENOENT)?;
    if entry.kind != kind {
        return Err(errno::EINVAL);
    }
    if entry.rights & need != need {
        return Err(errno::EACCES);
    }
    Ok(entry)
}

/// A new notification object: `(wait end, signal end)` handles.
pub fn notify_create() -> Result<(u64, u64), i64> {
    let id = notify::create(1).map_err(|_| errno::ENOMEM)?;
    let wait = match handles::open(HandleKind::Notify, rights::WAIT | rights::TRANSFER, id) {
        Ok(handle) => handle,
        Err(_) => {
            notify::release(id, true);
            notify::release(id, false);
            return Err(errno::ENOMEM);
        }
    };
    match handles::open(HandleKind::Notify, rights::SIGNAL | rights::TRANSFER, id) {
        Ok(signal) => Ok((wait, signal)),
        Err(_) => {
            let _ = close_handle(wait);
            notify::release(id, false);
            Err(errno::ENOMEM)
        }
    }
}

/// Signal the object `handle` (a signal end) names with `bits`.
pub fn notify_signal(handle: u64, bits: u64) -> Result<(), i64> {
    let entry = entry(handle, HandleKind::Notify, rights::SIGNAL)?;
    match notify::signal(entry.object_id, bits) {
        Ok(watchers) => {
            super::mark_all(watchers);
            Ok(())
        }
        Err(notify::Error::NoWaiter) => Err(errno::EPIPE),
        Err(notify::Error::BadBits) => Err(errno::EINVAL),
        Err(_) => Err(errno::ENOENT),
    }
}

/// Take (or, with `peek`, read) the word of the object `handle` (a wait
/// end) names.
pub fn notify_take(handle: u64, peek: bool) -> Result<u64, i64> {
    let entry = entry(handle, HandleKind::Notify, rights::WAIT)?;
    let word = if peek {
        notify::peek(entry.object_id)
    } else {
        notify::take(entry.object_id)
    };
    word.map_err(|_| errno::ENOENT)
}

/// A wait end of the caller's doorbell for kernel source `kind`.
pub fn doorbell(kind: u64) -> Result<u64, i64> {
    let kind = Kind::from_number(kind).ok_or(errno::EINVAL)?;
    let me = task::current();
    let id = doorbells::open(kind, me).map_err(|error| match error {
        doorbells::Error::NotOwner => errno::EACCES,
        doorbells::Error::Full => errno::ENOMEM,
    })?;
    // The kernel's doorbells are the task's own: no TRANSFER.
    handles::open(HandleKind::Notify, rights::WAIT, id).map_err(|_| {
        notify::release(id, true);
        errno::ENOMEM
    })
}

/// A new wait set for the caller.
pub fn set_create() -> Result<u64, i64> {
    let me = task::current();
    let held = handles::entries_for_task(me)
        .iter()
        .filter(|(_, entry)| entry.kind == HandleKind::WaitSet)
        .count();
    if held >= crate::limits::WAITSETS_PER_TASK {
        return Err(errno::EMFILE);
    }
    let id = super::create().map_err(|_| errno::ENOMEM)?;
    handles::open(HandleKind::WaitSet, 0, id).map_err(|_| {
        super::close(id);
        errno::ENOMEM
    })
}

/// What a wait-set control names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Control {
    Add,
    Modify,
    Remove,
}

/// The kind of source an item names: an endpoint handle, a notification
/// wait end, a descriptor number.
pub const SOURCE_ENDPOINT: u32 = 1;
pub const SOURCE_NOTIFY: u32 = 2;
pub const SOURCE_FD: u32 = 3;

/// Add, modify or remove item `token` of the set `handle` names.
pub fn set_control(
    handle: u64,
    control: Control,
    kind: u32,
    source: u64,
    token: u64,
    interest: u32,
) -> Result<(), i64> {
    let set = entry(handle, HandleKind::WaitSet, 0)?.object_id;
    // Readable is what an endpoint or a notification can be; a descriptor
    // item may ask for writable too.
    let interest = match interest & (super::READABLE | super::WRITABLE) {
        0 => super::READABLE,
        asked => asked,
    };
    let result = match control {
        Control::Add => super::add(set, token, resolve(kind, source)?, interest),
        Control::Modify => super::modify(set, token, interest),
        Control::Remove => super::remove(set, token),
    };
    result.map_err(|error| match error {
        Error::Token if control == Control::Add => errno::EEXIST,
        Error::Token | Error::Gone | Error::Source => errno::ENOENT,
        Error::Full => errno::ENOSPC,
        Error::TooManySets => errno::ENOMEM,
    })
}

/// The source an item names, checked against the caller's table: an
/// endpoint needs `CALL` (as `recv`), a notification its wait end, a
/// descriptor must be open.
fn resolve(kind: u32, source: u64) -> Result<Source, i64> {
    match kind {
        SOURCE_ENDPOINT => {
            let entry = entry(source, HandleKind::Channel, rights::CALL)?;
            Ok(Source::Endpoint(entry.object_id))
        }
        SOURCE_NOTIFY => {
            let entry = entry(source, HandleKind::Notify, rights::WAIT)?;
            Ok(Source::Notify(entry.object_id))
        }
        SOURCE_FD => {
            let fd = usize::try_from(source).map_err(|_| errno::EBADF)?;
            task::fd_poll(fd, 0).ok_or(errno::EBADF)?;
            Ok(Source::Fd(fd))
        }
        _ => Err(errno::EINVAL),
    }
}

/// Park on the set `handle` names: up to `max` ready items.
pub fn set_wait(handle: u64, max: usize, deadline_ns: Option<u64>) -> Result<Vec<Ready>, i64> {
    let set = entry(handle, HandleKind::WaitSet, 0)?.object_id;
    wait::wait(set, max, deadline_ns).map_err(|error| match error {
        WaitError::Gone => errno::ENOENT,
        WaitError::TimedOut => errno::ETIMEDOUT,
        WaitError::Interrupted => errno::ECANCELED,
    })
}

/// Close a notification end or a wait set in the caller's table.
pub fn close_handle(handle: u64) -> Result<(), i64> {
    close_handle_for(task::current(), handle)
}

/// [`close_handle`] for `slot`'s table (task teardown).
pub fn close_handle_for(slot: usize, handle: u64) -> Result<(), i64> {
    let entry = handles::get_for_task(slot, handle).map_err(|_| errno::ENOENT)?;
    match entry.kind {
        HandleKind::Notify => {
            handles::close_for_task(slot, handle).map_err(|_| errno::ENOENT)?;
            super::mark_all(notify::release(
                entry.object_id,
                entry.rights & rights::WAIT != 0,
            ));
            Ok(())
        }
        HandleKind::WaitSet => {
            handles::close_for_task(slot, handle).map_err(|_| errno::ENOENT)?;
            super::close(entry.object_id);
            Ok(())
        }
        _ => Err(errno::EINVAL),
    }
}
