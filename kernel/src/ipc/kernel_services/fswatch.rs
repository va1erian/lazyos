//! `os.lazy.fswatch.v1` (`idl/fswatch.midl`): being told of changes to files,
//! for programs that speak Messenger.
//!
//! The watchers are those of [`crate::fs::watch`], on the descriptors `inotify`
//! uses too, in the caller's own table. A call that waits parks the caller
//! inside its own call, with no lock held.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::{bad_reply, Caller, Fault};
use libmessenger::ParcelView;
use messenger_generated::os_lazy_fswatch_v1 as wire;

use super::vfs::{caller, fault as file_fault, follow};
use super::{encode, Request};
use crate::arch::time::monotonic_ns;
use crate::fs::vfs::{Id, Last};
use crate::fs::watch::{Add, Error, Event, Wait, Watcher, ALL};
use crate::task::{self, Fd};

/// The registry name.
pub const NAME: &str = wire::SERVICE_NAME;
/// The interface id.
pub const INTERFACE: u64 = wire::INTERFACE_ID;

/// Longest wait of one call, well inside the interface's deadline.
pub const WAIT_MAX_MS: u32 = 10_000;
/// What the changes of one answer may take, and what each costs besides its
/// name: well inside a reply.
const ANSWER_BYTES: usize = 12 * 1024;
const CHANGE_COST: usize = 64;

/// Answer one request as the current task.
pub fn serve(parcel: &ParcelView<'_>) -> Vec<u8> {
    let reply = wire::dispatch(&mut Watchers, &Request(parcel));
    encode(&reply, || {
        bad_reply(parcel.header.interface_id, parcel.header.method)
    })
}

/// The interface's handler. It keeps nothing between calls.
struct Watchers;

impl wire::Server for Watchers {
    fn open(&mut self, _cx: &Caller) -> Result<u32, Fault> {
        // Not by the id a path would be judged by: whose share it counts to.
        let watcher = Watcher::open(Id::current())
            .map_err(|_| Fault::refuse(Errno::MFILE, "this user has 32 watchers"))?;
        let fd = task::fd_open(Fd::Watch { watcher }).ok_or(Fault::errno(Errno::MFILE))?;
        // It is nobody else's business, a program started next included.
        task::fd_set_cloexec(fd, true);
        u32::try_from(fd).map_err(|_| Fault::errno(Errno::MFILE))
    }

    fn add(
        &mut self,
        _cx: &Caller,
        fd: u32,
        path: String,
        events: u32,
        follow_last: bool,
    ) -> Result<u32, Fault> {
        if events == 0 || events & !ALL != 0 {
            return Err(Fault::refuse(Errno::INVAL, "the events are of 0xfff"));
        }
        let watcher = opened(fd)?;
        let id = caller()?;
        let last = if follow_last {
            Last::Follow
        } else {
            Last::Keep
        };
        let place = follow(id, &path, last)?;
        let add = Add {
            mask: events,
            ..Add::default()
        };
        let watch = watcher.add(id, &place, add).map_err(fault)?;
        Ok(watch.unsigned_abs())
    }

    fn remove(&mut self, _cx: &Caller, fd: u32, watch: u32) -> Result<(), Fault> {
        let watch = i32::try_from(watch).map_err(|_| Fault::errno(Errno::INVAL))?;
        opened(fd)?.remove(watch).map_err(fault)
    }

    fn read(&mut self, _cx: &Caller, fd: u32, wait_ms: u32) -> Result<Vec<wire::Change>, Fault> {
        let watcher = opened(fd)?;
        let wait = match wait_ms {
            0 => Wait::No,
            1..=WAIT_MAX_MS => {
                Wait::Until(monotonic_ns().saturating_add(u64::from(wait_ms) * 1_000_000))
            }
            _ => return Err(Fault::refuse(Errno::INVAL, "a wait is 10 s at most")),
        };
        let mut room = ANSWER_BYTES;
        let fits = |event: &Event| {
            let left = room.checked_sub(event.name.len() + CHANGE_COST);
            room = left.unwrap_or(room);
            left.is_some()
        };
        let events = watcher.read(wait, fits).map_err(fault)?;
        Ok(events.into_iter().map(change).collect())
    }

    fn close(&mut self, _cx: &Caller, fd: u32) -> Result<(), Fault> {
        opened(fd)?;
        task::fd_close(fd as usize);
        Ok(())
    }
}

fn change(event: Event) -> wire::Change {
    wire::Change {
        // Lost events are no watch's.
        watch: u32::try_from(event.watch).unwrap_or(0),
        events: event.kind,
        cookie: event.cookie,
        name: event.name,
    }
}

/// The watcher behind the caller's descriptor `fd`; any other descriptor is not
/// this interface's business.
fn opened(fd: u32) -> Result<Arc<Watcher>, Fault> {
    match task::fd_clone(fd as usize) {
        Some(Fd::Watch { ref watcher }) => Ok(Arc::clone(watcher)),
        _ => Err(Fault::errno(Errno::BADF)),
    }
}

fn fault(error: Error) -> Fault {
    Fault::errno(match error {
        Error::File(error) => return file_fault(error),
        Error::Invalid | Error::TooSmall => Errno::INVAL,
        Error::Exists => Errno::EXIST,
        Error::TooMany => Errno::NOSPC,
        Error::WouldBlock => Errno::AGAIN,
        Error::TimedOut => Errno::TIMEDOUT,
        Error::Interrupted => Errno::INTR,
    })
}
