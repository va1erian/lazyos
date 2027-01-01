//! The preopens of a WASI program (`process::preopens`): opened at its
//! first call, as the program itself, and answered by `fd_prestat_get` and
//! `fd_prestat_dir_name`, which a libc asks from descriptor 3 up at start
//! until one answers `BADF`.

use alloc::string::String;
use alloc::vec::Vec;

use super::user::put;
use super::Ret;
use crate::process::linux::abi::O_DIRECTORY;
use crate::process::linux::path as lpath;
use crate::sync::lock::Lock;
use crate::task::{self, MAX_TASKS};
use tracefmt::Channel;
use wasiabi::{errno, layout};

/// Each task's preopen descriptors and the path each stands for.
static OPENED: Lock<[Option<Vec<(u64, String)>>; MAX_TASKS]> =
    Lock::new("wasi preopen fds", [const { None }; MAX_TASKS]);

/// Open the current task's preopens, once: each as a directory, read
/// only, with its own identity. One that cannot be opened (missing, or not
/// the program's to open) is left out, and said.
pub(super) fn open_pending() {
    let me = task::current();
    if OPENED.lock().get(me).is_some_and(Option::is_some) {
        return;
    }
    let mut opened = Vec::new();
    for path in crate::process::preopens::take(me) {
        let fd = lpath::open_named(&path, O_DIRECTORY, 0, super::paths::refuse_fifo);
        match super::linux(fd) {
            Ok(fd) => opened.push((fd, path)),
            Err(code) => crate::trace::fail!(
                Channel::Proc,
                "WASI",
                "task={me} preopen not opened errno={code} path={path}"
            ),
        }
        // Each open snapshots a directory: take interrupts between them
        // (no lock is held here).
        crate::latency::window::poll_point();
    }
    if let Some(entry) = OPENED.lock().get_mut(me) {
        *entry = Some(opened);
    }
}

/// The path preopen `fd` stands for. A record whose descriptor no longer
/// names that directory (closed or replaced through a native call, which
/// this table does not see) is dropped and is no preopen.
fn path_of(fd: u64) -> Result<String, u16> {
    let recorded = {
        let table = OPENED.lock();
        let mine = table.get(task::current()).and_then(Option::as_ref);
        mine.and_then(|list| list.iter().find(|(open, _)| *open == fd))
            .map(|(_, path)| path.clone())
            .ok_or(errno::BADF)?
    };
    // Asked with the table unlocked: the descriptor table has a lock of
    // its own.
    if crate::process::linux::cwd::dir_path_of_fd(fd)
        .ok()
        .as_deref()
        != Some(recorded.as_str())
    {
        closed(fd);
        return Err(errno::BADF);
    }
    Ok(recorded)
}

/// `fd_prestat_get(fd, out)`.
pub(super) fn prestat_get(fd: u64, out: u64) -> Ret {
    let path = path_of(fd)?;
    put(out, &layout::prestat_dir(path.len() as u32))
}

/// `fd_prestat_dir_name(fd, buf, len)`: the path, without a NUL.
pub(super) fn dir_name(fd: u64, buf: u64, len: u64) -> Ret {
    let path = path_of(fd)?;
    if len < path.len() as u64 {
        return Err(errno::NAMETOOLONG);
    }
    put(buf, path.as_bytes())
}

/// `fd` was closed: it is no preopen now.
pub(super) fn closed(fd: u64) {
    if let Some(Some(list)) = OPENED.lock().get_mut(task::current()) {
        list.retain(|(open, _)| *open != fd);
    }
}

/// `from` became `to`: `to`'s standing is replaced by `from`'s.
pub(super) fn renumbered(from: u64, to: u64) {
    if let Some(Some(list)) = OPENED.lock().get_mut(task::current()) {
        list.retain(|(open, _)| *open != to);
        for (open, _) in list.iter_mut() {
            if *open == from {
                *open = to;
            }
        }
    }
}

/// Forget `slot`'s preopens: the task was reaped.
pub(crate) fn forget(slot: usize) {
    let previous = OPENED.lock().get_mut(slot).and_then(Option::take);
    drop(previous);
}

/// How many tasks hold a preopen record (the suite's leak checks).
#[cfg(lazyos_tests)]
pub(crate) fn live_count() -> usize {
    OPENED.lock().iter().filter(|entry| entry.is_some()).count()
}
