//! POSIX message queues (240-245): `mq_open`, `mq_unlink`, `mq_timedsend`,
//! `mq_timedreceive`, `mq_notify` and `mq_getsetattr`, on a descriptor
//! ([`Fd::Queue`]) of the queue object `os.lazy.mqueue.v1` serves too
//! ([`crate::ipc::mqueue`]).

use alloc::string::String;
use alloc::sync::Arc;

use crate::fs;
use crate::fs::vfs::Id;
use crate::ipc::mqueue::{self, Create, Error, Event, File, Message, Until};
use crate::task::signal::NSIG;
use crate::task::{self, Fd};
use crate::user_ptr::{self, CStrError, ReadVecError};

use super::errno::*;
use super::flags::{O_NONBLOCK, S_IFREG};
use super::stat::Attrs;

const O_ACCMODE: u64 = 3;
const O_WRONLY: u64 = 1;
const O_RDWR: u64 = 2;
const O_CREAT: u64 = 0o100;
const O_EXCL: u64 = 0o200;

const SIGEV_SIGNAL: i32 = 0;
const SIGEV_NONE: i32 = 1;

const NS_PER_SEC: i64 = 1_000_000_000;
/// Longest name read, and its NUL: one more than a queue may have.
const NAME_BYTES: usize = 257;

/// `struct mq_attr`: eight longs, four of them used.
type Attr = [u64; 8];

fn refused(error: Error) -> u64 {
    err(match error {
        Error::NotFound => ENOENT,
        Error::Exists => EEXIST,
        Error::Access => EACCES,
        Error::NotPermitted => EPERM,
        Error::Invalid => EINVAL,
        Error::NameTooLong => ENAMETOOLONG,
        Error::NoSpace => ENOSPC,
        Error::Quota => EMFILE,
        Error::Size => EMSGSIZE,
        Error::WouldBlock => EAGAIN,
        Error::TimedOut => ETIMEDOUT,
        Error::Interrupted => EINTR,
        Error::Busy => EBUSY,
    })
}

/// The name at `ptr`: the C library took the leading slash off.
fn read_name(ptr: u64) -> Result<String, u64> {
    let bytes = user_ptr::try_cstr(ptr, NAME_BYTES).map_err(|error| match error {
        CStrError::Fault => err(EFAULT),
        CStrError::Unterminated => err(ENAMETOOLONG),
    })?;
    String::from_utf8(bytes).map_err(|_| err(EINVAL))
}

fn read_attr(ptr: u64) -> Result<Attr, u64> {
    let mut attr = Attr::default();
    for (index, word) in attr.iter_mut().enumerate() {
        *word = user_ptr::try_read_at(ptr, index).map_err(|_| err(EFAULT))?;
    }
    Ok(attr)
}

/// `mq_open(name, oflag, mode, attr)`: the descriptor closes on `execve`
/// whether asked or not.
pub(super) fn sys_mq_open(name: u64, flags: u64, mode: u64, attr: u64) -> u64 {
    open(name, flags, mode, attr).unwrap_or_else(|code| code)
}

fn open(name: u64, flags: u64, mode: u64, attr: u64) -> Result<u64, u64> {
    let limits = match attr {
        0 => (mqueue::MESSAGES_MAX, mqueue::SIZE_MAX),
        _ => {
            let [_, messages, size, ..] = read_attr(attr)?;
            // Beyond any limit when it does not fit, negative ones too.
            (messages as usize, size as usize)
        }
    };
    let name = read_name(name)?;
    let access = match flags & O_ACCMODE {
        0 => (true, false),
        O_WRONLY => (false, true),
        O_RDWR => (true, true),
        _ => return Err(err(EINVAL)),
    };
    let create = (flags & O_CREAT != 0).then(|| Create {
        exclusive: flags & O_EXCL != 0,
        mode: (mode & 0o777) as u16 & !fs::abi_umask(),
        messages: limits.0,
        size: limits.1,
    });
    let id = Id::current();
    let (file, made) = File::open(id, &name, access, create).map_err(refused)?;
    file.set_nonblock(flags & O_NONBLOCK != 0);
    let Some(fd) = task::fd_open(Fd::Queue {
        file: Arc::new(file),
    }) else {
        if made {
            // A call that fails makes nothing.
            let _ = mqueue::remove(id, &name);
        }
        return Err(err(EMFILE));
    };
    task::fd_set_cloexec(fd, true);
    Ok(fd as u64)
}

/// `mq_unlink(name)`.
pub(super) fn sys_mq_unlink(name: u64) -> u64 {
    let name = match read_name(name) {
        Ok(name) => name,
        Err(code) => return code,
    };
    match mqueue::remove(Id::current(), &name) {
        Ok(()) => 0,
        Err(error) => refused(error),
    }
}

/// The queue behind `fd`, out of the table so that no lock is held while a
/// call waits.
fn file_of(fd: u64) -> Result<Arc<File>, u64> {
    match task::fd_clone(fd as usize) {
        Some(Fd::Queue { ref file }) => Ok(Arc::clone(file)),
        _ => Err(err(EBADF)),
    }
}

/// The absolute wall clock time at `ptr`, or for ever without one.
fn read_until(ptr: u64) -> Result<Until, u64> {
    if ptr == 0 {
        return Ok(Until::Forever);
    }
    let read = |index| user_ptr::try_read_at::<i64>(ptr, index).map_err(|_| err(EFAULT));
    let (seconds, nanos) = (read(0)?, read(1)?);
    if seconds < 0 || !(0..NS_PER_SEC).contains(&nanos) {
        return Err(err(EINVAL));
    }
    Ok(Until::Wall(seconds as u64, nanos as u64))
}

/// `mq_timedsend(fd, data, len, priority, abs_timeout)`.
pub(super) fn sys_mq_timedsend(fd: u64, data: u64, len: u64, priority: u64, timeout: u64) -> u64 {
    match send(fd, data, len, priority as u32, timeout) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

fn send(fd: u64, data: u64, len: u64, priority: u32, timeout: u64) -> Result<(), u64> {
    let until = read_until(timeout)?;
    if priority >= mqueue::PRIORITIES {
        return Err(err(EINVAL));
    }
    let file = file_of(fd)?;
    if !file.writable() {
        return Err(err(EBADF));
    }
    if len > file.queue().info().size as u64 {
        return Err(err(EMSGSIZE));
    }
    let data = user_ptr::try_read_vec(data, len as usize).map_err(|error| match error {
        ReadVecError::Fault => err(EFAULT),
        _ => err(ENOMEM),
    })?;
    let until = (!file.nonblock()).then_some(until);
    let message = Message { priority, data };
    file.queue().send(message, until).map_err(refused)
}

/// `mq_timedreceive(fd, data, len, priority, abs_timeout)`: the message's
/// length.
pub(super) fn sys_mq_timedreceive(
    fd: u64,
    data: u64,
    len: u64,
    priority: u64,
    timeout: u64,
) -> u64 {
    receive(fd, data, len, priority, timeout).unwrap_or_else(|code| code)
}

fn receive(fd: u64, data: u64, len: u64, priority: u64, timeout: u64) -> Result<u64, u64> {
    let until = read_until(timeout)?;
    let file = file_of(fd)?;
    if !file.readable() {
        return Err(err(EBADF));
    }
    if len < file.queue().info().size as u64 {
        return Err(err(EMSGSIZE));
    }
    let until = (!file.nonblock()).then_some(until);
    let message = file.queue().receive(until).map_err(refused)?;
    // As on Linux, a message that cannot be put down is gone.
    user_ptr::try_copy_to(data, &message.data).map_err(|_| err(EFAULT))?;
    if priority != 0 {
        user_ptr::try_write(priority, message.priority).map_err(|_| err(EFAULT))?;
    }
    Ok(message.data.len() as u64)
}

/// `mq_notify(fd, sevp)`: a signal when a message comes to the empty queue;
/// null takes that back.
///
/// `SIGEV_THREAD` is `EINVAL`: a C library has it delivered through a netlink
/// socket, which there is none of here, so it does not get this far.
pub(super) fn sys_mq_notify(fd: u64, sevp: u64) -> u64 {
    match notify(fd, sevp) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

fn notify(fd: u64, sevp: u64) -> Result<(), u64> {
    let event = match sevp {
        0 => None,
        _ => Some(read_event(sevp)?),
    };
    let file = file_of(fd)?;
    match event {
        Some(event) => file.queue().register(event).map_err(refused),
        None => {
            file.queue().unregister();
            Ok(())
        }
    }
}

fn read_event(sevp: u64) -> Result<Event, u64> {
    let fault = |_| err(EFAULT);
    let value = user_ptr::try_read::<u64>(sevp).map_err(fault)?;
    let signo = user_ptr::try_read_field::<i32>(sevp, 8).map_err(fault)?;
    match user_ptr::try_read_field::<i32>(sevp, 12).map_err(fault)? {
        SIGEV_NONE => Ok(Event::Nothing),
        SIGEV_SIGNAL => match u8::try_from(signo) {
            // Signal 0 is one to register with, and never sent.
            Ok(0) => Ok(Event::Nothing),
            Ok(signo) if usize::from(signo) < NSIG => Ok(Event::Signal { signo, value }),
            _ => Err(err(EINVAL)),
        },
        _ => Err(err(EINVAL)),
    }
}

/// `mq_getsetattr(fd, new, old)`: `O_NONBLOCK` is all that can be set.
pub(super) fn sys_mq_getsetattr(fd: u64, new: u64, old: u64) -> u64 {
    match getsetattr(fd, new, old) {
        Ok(()) => 0,
        Err(code) => code,
    }
}

fn getsetattr(fd: u64, new: u64, old: u64) -> Result<(), u64> {
    let new = match new {
        0 => None,
        _ => Some(read_attr(new)?[0]),
    };
    if new.is_some_and(|flags| flags & !O_NONBLOCK != 0) {
        return Err(err(EINVAL));
    }
    let file = file_of(fd)?;
    let info = file.queue().info();
    let flags = u64::from(file.nonblock()) * O_NONBLOCK;
    let attr: Attr = [
        flags,
        info.messages as u64,
        info.size as u64,
        file.queue().len() as u64,
        0,
        0,
        0,
        0,
    ];
    if let Some(flags) = new {
        file.set_nonblock(flags & O_NONBLOCK != 0);
    }
    if old != 0 {
        user_ptr::try_copy_words(old, &attr).map_err(|_| err(EFAULT))?;
    }
    Ok(())
}

/// `fstat`: a file with the queue's owner and mode.
pub(super) fn attrs(fd: u64) -> Result<Attrs, u64> {
    let file = file_of(fd)?;
    let info = file.queue().info();
    let mode = S_IFREG | u32::from(info.mode);
    Ok(Attrs {
        uid: info.uid,
        gid: info.gid,
        ..Attrs::anonymous(mode, 0, fd)
    })
}
