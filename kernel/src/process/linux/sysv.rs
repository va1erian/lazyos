//! System V IPC (29-31, 64-71, 220): the arguments, the structures and the
//! errors, around [`crate::ipc::sysv`], which `os.lazy.sysvipc.v1` uses too.

use alloc::vec::Vec;

use crate::fs::vfs::Id;
use crate::ipc::mqueue::Until;
use crate::ipc::sysv::{Error, Get, Header, Which, OBJECTS_MAX};
use crate::user_ptr;

use super::errno::*;

pub(super) mod msg;
mod proc;
pub(super) mod sem;
pub(super) mod shm;

pub(super) use proc::{contents, FILES};

const IPC_CREAT: u64 = 0o1000;
const IPC_EXCL: u64 = 0o2000;
const IPC_NOWAIT: u64 = 0o4000;

const IPC_RMID: u64 = 0;
const IPC_SET: u64 = 1;
const IPC_STAT: u64 = 2;
const IPC_INFO: u64 = 3;

const NS_PER_SEC: u64 = 1_000_000_000;

fn refused(error: Error) -> u64 {
    err(match error {
        Error::NotFound => ENOENT,
        Error::Exists => EEXIST,
        Error::Access => EACCES,
        Error::NotPermitted => EPERM,
        Error::Invalid => EINVAL,
        Error::NoSpace => ENOSPC,
        Error::NoMemory => ENOMEM,
        Error::TooBig => E2BIG,
        Error::NoSemaphore => EFBIG,
        Error::Range => ERANGE,
        Error::WouldBlock | Error::TimedOut => EAGAIN,
        Error::NoMessage => ENOMSG,
        Error::Removed => EIDRM,
        Error::Interrupted => EINTR,
    })
}

fn answer(result: Result<u64, u64>) -> u64 {
    result.unwrap_or_else(|code| code)
}

/// The caller, as the objects judge it.
fn caller() -> Id {
    Id::current()
}

/// The `key` and `flags` of a `get` call.
fn wanted(key: u64, flags: u64) -> Get {
    Get {
        key: key as i32,
        create: flags & IPC_CREAT != 0,
        exclusive: flags & IPC_EXCL != 0,
        mode: (flags & 0o777) as u16,
    }
}

/// An id argument: an `int` that is not negative.
fn id_of(id: u64) -> Result<i32, u64> {
    let id = id as i32;
    if id < 0 {
        return Err(err(EINVAL));
    }
    Ok(id)
}

/// The id argument of a `STAT` command that wants an object's place. An id
/// does as well, as on Linux: the place is in its low bits.
fn place(id: i32, any: bool) -> Which {
    Which::Index {
        index: id as usize % OBJECTS_MAX,
        any,
    }
}

/// A structure for the caller, field after field.
#[derive(Default)]
struct Record(Vec<u8>);

impl Record {
    /// 32-bit fields.
    fn ints(mut self, values: &[u32]) -> Record {
        for value in values {
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        self
    }

    /// 64-bit fields.
    fn longs(mut self, values: &[u64]) -> Record {
        for value in values {
            self.0.extend_from_slice(&value.to_le_bytes());
        }
        self
    }

    /// `struct ipc64_perm`: 48 bytes. `mode` is the header's and what else the
    /// kind of object keeps there.
    fn perm(self, header: &Header, mode: u32) -> Record {
        self.ints(&[
            header.key as u32,
            header.uid,
            header.gid,
            header.creator_uid,
            header.creator_gid,
            mode,
            u32::from(header.sequence()),
            0,
        ])
        .longs(&[0, 0])
    }

    fn put(self, to: u64) -> Result<(), u64> {
        user_ptr::try_copy_to(to, &self.0).map_err(|_| err(EFAULT))
    }
}

/// The owner, group and mode in the structure an `IPC_SET` is given.
fn read_owner(from: u64) -> Result<((u32, u32), u16), u64> {
    let field = |at| user_ptr::try_read_field::<u32>(from, at).map_err(|_| err(EFAULT));
    let (uid, gid, mode) = (field(4)?, field(8)?, field(20)?);
    if uid == u32::MAX || gid == u32::MAX {
        return Err(err(EINVAL));
    }
    Ok(((uid, gid), (mode & 0o777) as u16))
}

/// The end of a wait of the `struct timespec` at `timeout`, if there is one.
fn until(timeout: u64) -> Result<Until, u64> {
    if timeout == 0 {
        return Ok(Until::Forever);
    }
    let word = |index| user_ptr::try_read_at::<u64>(timeout, index).map_err(|_| err(EFAULT));
    let (seconds, nanos) = (word(0)?, word(1)?);
    if (seconds as i64) < 0 || nanos >= NS_PER_SEC {
        return Err(err(EINVAL));
    }
    let length = seconds.saturating_mul(NS_PER_SEC).saturating_add(nanos);
    let now = crate::arch::time::monotonic_ns();
    Ok(Until::At(now.saturating_add(length)))
}
