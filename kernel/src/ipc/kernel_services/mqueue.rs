//! `os.lazy.mqueue.v1` (`idl/mqueue.midl`): POSIX message queues by name, for
//! programs that speak Messenger.
//!
//! The queues are those of [`crate::ipc::mqueue`], which the Linux calls use
//! too. Each method opens the one it names as the caller, so the queue's mode
//! is asked every time. A call that waits parks the caller inside its own call:
//! no lock is held and nobody else is kept from the queue.

use alloc::string::String;
use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::{bad_reply, Caller, Fault};
use libmessenger::ParcelView;
use messenger_generated::os_lazy_mqueue_v1 as wire;

use super::{encode, Request};
use crate::arch::time::monotonic_ns;
use crate::fs;
use crate::fs::vfs::Id;
use crate::ipc::mqueue::{self, Create, Error, Message, Until};
use crate::process::fsops;

/// The registry name.
pub const NAME: &str = wire::SERVICE_NAME;
/// The interface id.
pub const INTERFACE: u64 = wire::INTERFACE_ID;

/// Most names one `List` answers: what fits a reply when each is the longest.
pub const LIST_MAX: usize = 60;
/// Longest wait of one call, well inside the interface's deadline.
pub const WAIT_MAX_MS: u32 = 10_000;

/// Answer one request as the current task.
pub fn serve(parcel: &ParcelView<'_>) -> Vec<u8> {
    let reply = wire::dispatch(&mut Queues, &Request(parcel));
    encode(&reply, || {
        bad_reply(parcel.header.interface_id, parcel.header.method)
    })
}

/// The interface's handler. It keeps nothing between calls.
struct Queues;

impl wire::Server for Queues {
    fn create(
        &mut self,
        _cx: &Caller,
        name: String,
        mode: u32,
        capacity: u32,
        message_size: u32,
    ) -> Result<(), Fault> {
        let mode = u16::try_from(mode)
            .ok()
            .filter(|mode| mode & !0o777 == 0)
            .ok_or(Fault::errno(Errno::INVAL))?;
        // The umask is the mount table's to tell (`provider_would_wait`).
        if fsops::provider_would_wait() {
            return Err(Fault::errno(Errno::AGAIN));
        }
        let create = Create {
            exclusive: true,
            mode: mode & !fs::abi_umask(),
            messages: capacity as usize,
            size: message_size as usize,
        };
        let made = mqueue::open(Id::current(), &name, (false, false), Some(create));
        made.map(|_| ()).map_err(fault)
    }

    fn list(&mut self, _cx: &Caller, after: String) -> Result<Vec<String>, Fault> {
        mqueue::list(Id::current(), &after, LIST_MAX).map_err(fault)
    }

    fn stat(&mut self, _cx: &Caller, name: String) -> Result<wire::QueueInfo, Fault> {
        let queue = mqueue::inspect(Id::current(), &name).map_err(fault)?;
        let info = queue.info();
        Ok(wire::QueueInfo {
            // Small numbers: `MESSAGES_MAX` and `SIZE_MAX` at most.
            capacity: info.messages as u32,
            message_size: info.size as u32,
            waiting: queue.len() as u32,
            mode: u32::from(info.mode),
            uid: info.uid,
            gid: info.gid,
        })
    }

    fn send(
        &mut self,
        _cx: &Caller,
        name: String,
        priority: u32,
        data: Vec<u8>,
        wait_ms: u32,
    ) -> Result<(), Fault> {
        let until = until(wait_ms)?;
        let (queue, _) = mqueue::open(Id::current(), &name, (false, true), None).map_err(fault)?;
        queue.send(Message { priority, data }, until).map_err(fault)
    }

    fn receive(
        &mut self,
        _cx: &Caller,
        name: String,
        wait_ms: u32,
    ) -> Result<wire::ReceiveReply, Fault> {
        let until = until(wait_ms)?;
        let (queue, _) = mqueue::open(Id::current(), &name, (true, false), None).map_err(fault)?;
        let Message { priority, data } = queue.receive(until).map_err(fault)?;
        Ok(wire::ReceiveReply { priority, data })
    }

    fn remove(&mut self, _cx: &Caller, name: String) -> Result<(), Fault> {
        mqueue::remove(Id::current(), &name).map_err(fault)
    }
}

/// The end of a wait of `wait_ms`, or no wait at all for 0.
fn until(wait_ms: u32) -> Result<Option<Until>, Fault> {
    match wait_ms {
        0 => Ok(None),
        1..=WAIT_MAX_MS => {
            let end = monotonic_ns().saturating_add(u64::from(wait_ms) * 1_000_000);
            Ok(Some(Until::At(end)))
        }
        _ => Err(Fault::refuse(Errno::INVAL, "a wait is 10 s at most")),
    }
}

fn fault(error: Error) -> Fault {
    Fault::errno(match error {
        Error::NotFound => Errno::NOENT,
        Error::Exists => Errno::EXIST,
        Error::Access => Errno::ACCES,
        Error::NotPermitted => Errno::PERM,
        Error::Invalid => Errno::INVAL,
        Error::NameTooLong => Errno::NAMETOOLONG,
        Error::NoSpace => Errno::NOSPC,
        Error::Quota => Errno::MFILE,
        Error::Size => Errno::MSGSIZE,
        Error::WouldBlock => Errno::AGAIN,
        Error::TimedOut => Errno::TIMEDOUT,
        Error::Interrupted => Errno::INTR,
        Error::Busy => Errno::BUSY,
    })
}
