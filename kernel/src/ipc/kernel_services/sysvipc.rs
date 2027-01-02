//! `os.lazy.sysvipc.v1` (`idl/sysvipc.midl`): System V shared memory, message
//! queues and semaphores by number, for programs that speak Messenger.
//!
//! The objects are those of [`crate::ipc::sysv`], which the Linux calls use
//! too, and each method is one call of it as the calling task. A call that
//! waits parks the caller inside its own call: no lock is held and nobody else
//! is kept from the object.

use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::{bad_reply, Caller, Fault};
use libmessenger::ParcelView;
use messenger_generated::os_lazy_sysvipc_v1 as wire;

use super::{encode, Request};
use crate::arch::time::monotonic_ns;
use crate::fs::vfs::Id;
use crate::ipc::mqueue::Until;
use crate::ipc::sysv::msg::{Message, Pick};
use crate::ipc::sysv::{msg, sem, shm, Error, Get, Header, Which};

/// The registry name.
pub const NAME: &str = wire::SERVICE_NAME;
/// The interface id.
pub const INTERFACE: u64 = wire::INTERFACE_ID;

/// Most objects one `List` answers: what fits a reply with room to spare.
pub const LIST_MAX: usize = 64;
/// Most bytes of a segment one call reads or writes.
pub const TRANSFER_MAX: usize = 16384;
/// Longest wait of one call, well inside the interface's deadline.
pub const WAIT_MAX_MS: u32 = 10_000;

/// Answer one request as the current task.
pub fn serve(parcel: &ParcelView<'_>) -> Vec<u8> {
    let reply = wire::dispatch(&mut Objects, &Request(parcel));
    encode(&reply, || {
        bad_reply(parcel.header.interface_id, parcel.header.method)
    })
}

/// The interface's handler. It keeps nothing between calls.
struct Objects;

/// The kinds of object.
enum Kind {
    Segment,
    Queue,
    Semaphores,
}

impl Kind {
    fn of(kind: u32) -> Result<Kind, Fault> {
        match kind {
            wire::OBJECT_KIND_SEGMENT => Ok(Kind::Segment),
            wire::OBJECT_KIND_QUEUE => Ok(Kind::Queue),
            wire::OBJECT_KIND_SEMAPHORES => Ok(Kind::Semaphores),
            _ => Err(Fault::errno(Errno::INVAL)),
        }
    }

    fn headers(&self) -> Result<Vec<Header>, Error> {
        let me = Id::current();
        Ok(match self {
            Kind::Segment => shm::list(me)?.iter().map(|stat| stat.header).collect(),
            Kind::Queue => msg::list(me)?.iter().map(|stat| stat.header).collect(),
            Kind::Semaphores => sem::list(me)?.iter().map(|stat| stat.header).collect(),
        })
    }

    fn header(&self, id: i32) -> Result<Header, Error> {
        let (me, which) = (Id::current(), Which::Id(id));
        Ok(match self {
            Kind::Segment => shm::stat(me, which)?.header,
            Kind::Queue => msg::stat(me, which)?.header,
            Kind::Semaphores => sem::stat(me, which)?.header,
        })
    }
}

impl wire::Server for Objects {
    fn list(&mut self, _cx: &Caller, kind: u32, from: u32) -> Result<wire::ListReply, Fault> {
        let headers = Kind::of(kind)?.headers().map_err(fault)?;
        let mut rest = headers
            .iter()
            .filter(|header| header.index() >= from as usize);
        let objects = rest.by_ref().take(LIST_MAX).map(info).collect();
        Ok(wire::ListReply {
            objects,
            // A place is under `OBJECTS_MAX`, and the first is never next.
            next: rest.next().map_or(0, |header| header.index() as u32),
        })
    }

    fn describe(&mut self, _cx: &Caller, kind: u32, id: i32) -> Result<wire::ObjectInfo, Fault> {
        let header = Kind::of(kind)?.header(id).map_err(fault)?;
        Ok(info(&header))
    }

    fn hand_over(
        &mut self,
        _cx: &Caller,
        kind: u32,
        id: i32,
        uid: u32,
        gid: u32,
        mode: u32,
    ) -> Result<(), Fault> {
        let (me, owner, mode) = (Id::current(), (uid, gid), mode_of(mode)?);
        match Kind::of(kind)? {
            Kind::Segment => shm::hand_over(me, id, owner, mode),
            Kind::Queue => msg::hand_over(me, id, owner, mode, None),
            Kind::Semaphores => sem::hand_over(me, id, owner, mode),
        }
        .map_err(fault)
    }

    fn remove(&mut self, _cx: &Caller, kind: u32, id: i32) -> Result<(), Fault> {
        let me = Id::current();
        match Kind::of(kind)? {
            Kind::Segment => shm::remove(me, id),
            Kind::Queue => msg::remove(me, id),
            Kind::Semaphores => sem::remove(me, id),
        }
        .map_err(fault)
    }

    fn open_segment(
        &mut self,
        _cx: &Caller,
        key: i32,
        size: u64,
        mode: u32,
        how: u32,
    ) -> Result<i32, Fault> {
        shm::get(Id::current(), &wanted(key, mode, how)?, size).map_err(fault)
    }

    fn stat_segment(&mut self, _cx: &Caller, id: i32) -> Result<wire::SegmentInfo, Fault> {
        let stat = shm::stat(Id::current(), Which::Id(id)).map_err(fault)?;
        Ok(wire::SegmentInfo {
            size: stat.size,
            attached: stat.attached as u32,
            creator_pid: stat.creator as u32,
            last_pid: stat.last as u32,
            attached_at: seconds(stat.attached_at),
            detached_at: seconds(stat.detached_at),
            removed: stat.removed,
        })
    }

    fn read_segment(
        &mut self,
        _cx: &Caller,
        id: i32,
        offset: u64,
        length: u32,
    ) -> Result<Vec<u8>, Fault> {
        let length = transfer(length as usize)?;
        shm::read(Id::current(), id, offset, length).map_err(fault)
    }

    fn write_segment(
        &mut self,
        _cx: &Caller,
        id: i32,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<(), Fault> {
        transfer(data.len())?;
        shm::write(Id::current(), id, offset, &data).map_err(fault)
    }

    fn open_queue(&mut self, _cx: &Caller, key: i32, mode: u32, how: u32) -> Result<i32, Fault> {
        msg::get(Id::current(), &wanted(key, mode, how)?).map_err(fault)
    }

    fn stat_queue(&mut self, _cx: &Caller, id: i32) -> Result<wire::QueueInfo, Fault> {
        let stat = msg::stat(Id::current(), Which::Id(id)).map_err(fault)?;
        Ok(wire::QueueInfo {
            // Small numbers: `MESSAGES_MAX` and `BYTES_MAX` at most.
            messages: stat.messages as u32,
            bytes: stat.bytes as u32,
            capacity: stat.capacity as u32,
            last_sender: stat.sent.pid as u32,
            last_receiver: stat.received.pid as u32,
            sent_at: seconds(stat.sent.at),
            received_at: seconds(stat.received.at),
        })
    }

    fn set_queue_capacity(&mut self, _cx: &Caller, id: i32, capacity: u32) -> Result<(), Fault> {
        msg::set_capacity(Id::current(), id, capacity as usize).map_err(fault)
    }

    fn send(
        &mut self,
        _cx: &Caller,
        id: i32,
        message_type: u64,
        data: Vec<u8>,
        wait_ms: u32,
    ) -> Result<(), Fault> {
        let kind = kind_of(message_type)?;
        let message = Message { kind, data };
        msg::send(Id::current(), id, message, until(wait_ms)?).map_err(fault)
    }

    fn receive(
        &mut self,
        _cx: &Caller,
        id: i32,
        select: u32,
        message_type: u64,
        wait_ms: u32,
    ) -> Result<wire::ReceiveReply, Fault> {
        let pick = match select {
            wire::SELECTION_ANY => Pick::Any,
            wire::SELECTION_EXACT => Pick::Kind(kind_of(message_type)?),
            wire::SELECTION_EXCEPT => Pick::Not(kind_of(message_type)?),
            wire::SELECTION_LOWEST_UP_TO => Pick::LowestTo(kind_of(message_type)?),
            _ => return Err(Fault::errno(Errno::INVAL)),
        };
        let whole = (msg::SIZE_MAX, false);
        let Message { kind, data } =
            msg::receive(Id::current(), id, pick, whole, until(wait_ms)?).map_err(fault)?;
        Ok(wire::ReceiveReply {
            // At least 1.
            message_type: kind as u64,
            data,
        })
    }

    fn open_semaphores(
        &mut self,
        _cx: &Caller,
        key: i32,
        count: u32,
        mode: u32,
        how: u32,
    ) -> Result<i32, Fault> {
        sem::get(Id::current(), &wanted(key, mode, how)?, count as usize).map_err(fault)
    }

    fn read_semaphores(
        &mut self,
        _cx: &Caller,
        id: i32,
    ) -> Result<wire::ReadSemaphoresReply, Fault> {
        let me = Id::current();
        let stat = sem::stat(me, Which::Id(id)).map_err(fault)?;
        let semaphores = sem::read(me, id).map_err(fault)?;
        Ok(wire::ReadSemaphoresReply {
            semaphores: semaphores
                .into_iter()
                .map(|semaphore| wire::Semaphore {
                    value: u32::from(semaphore.value),
                    pid: semaphore.pid as u32,
                    waiting_rise: semaphore.waiting_rise as u32,
                    waiting_zero: semaphore.waiting_zero as u32,
                })
                .collect(),
            operated_at: seconds(stat.operated),
        })
    }

    fn set_semaphores(
        &mut self,
        _cx: &Caller,
        id: i32,
        first: u32,
        values: Vec<u32>,
    ) -> Result<(), Fault> {
        let values: Vec<u16> = values
            .into_iter()
            .map(u16::try_from)
            .collect::<Result<_, _>>()
            .map_err(|_| fault(Error::Range))?;
        sem::write(Id::current(), id, first as usize, &values).map_err(fault)
    }

    fn operate(
        &mut self,
        _cx: &Caller,
        id: i32,
        operations: Vec<wire::Operation>,
        wait_ms: u32,
    ) -> Result<(), Fault> {
        let until = until(wait_ms)?;
        let ops = operations
            .iter()
            .map(|operation| {
                Ok(sem::Op {
                    index: u16::try_from(operation.index).map_err(|_| Error::NoSemaphore)?,
                    change: i16::try_from(operation.change).map_err(|_| Error::Range)?,
                    nowait: until.is_none(),
                    undo: operation.undo,
                })
            })
            .collect::<Result<Vec<_>, Error>>()
            .map_err(fault)?;
        sem::operate(Id::current(), id, ops, until.unwrap_or(Until::Forever)).map_err(fault)
    }
}

fn info(header: &Header) -> wire::ObjectInfo {
    wire::ObjectInfo {
        id: header.id,
        key: header.key,
        mode: u32::from(header.mode),
        uid: header.uid,
        gid: header.gid,
        creator_uid: header.creator_uid,
        creator_gid: header.creator_gid,
        changed: seconds(header.changed),
    }
}

/// A time of day, which is not before 1970.
fn seconds(at: i64) -> u64 {
    u64::try_from(at).unwrap_or(0)
}

/// Permission bits, and nothing else.
fn mode_of(mode: u32) -> Result<u16, Fault> {
    u16::try_from(mode)
        .ok()
        .filter(|mode| mode & !0o777 == 0)
        .ok_or(Fault::errno(Errno::INVAL))
}

/// How an object is asked for.
fn wanted(key: i32, mode: u32, how: u32) -> Result<Get, Fault> {
    let (create, exclusive) = match how {
        wire::OPEN_MODE_EXISTING => (false, false),
        wire::OPEN_MODE_CREATE => (true, false),
        wire::OPEN_MODE_CREATE_NEW => (true, true),
        _ => return Err(Fault::errno(Errno::INVAL)),
    };
    Ok(Get {
        key,
        create,
        exclusive,
        mode: mode_of(mode)?,
    })
}

/// The type of a message, from 1 on.
fn kind_of(message_type: u64) -> Result<i64, Fault> {
    i64::try_from(message_type)
        .ok()
        .filter(|kind| *kind > 0)
        .ok_or(Fault::errno(Errno::INVAL))
}

/// `length`, if one call moves that much.
fn transfer(length: usize) -> Result<usize, Fault> {
    match length <= TRANSFER_MAX {
        true => Ok(length),
        false => Err(Fault::refuse(Errno::INVAL, "a transfer is 16 KiB at most")),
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
        Error::NoSpace => Errno::NOSPC,
        Error::NoMemory => Errno::NOMEM,
        Error::TooBig => Errno::TOOBIG,
        Error::NoSemaphore => Errno::FBIG,
        Error::Range => Errno::RANGE,
        Error::WouldBlock => Errno::AGAIN,
        Error::NoMessage => Errno::NOMSG,
        Error::Removed => Errno::IDRM,
        Error::TimedOut => Errno::TIMEDOUT,
        Error::Interrupted => Errno::INTR,
    })
}
