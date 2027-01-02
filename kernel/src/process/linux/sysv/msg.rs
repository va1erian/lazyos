//! `msgget`, `msgsnd`, `msgrcv` and `msgctl`.

use super::*;
use crate::ipc::sysv::msg::{self, Message, Pick, BYTES_MAX, SIZE_MAX};
use crate::ipc::sysv::{Which, USER_OBJECTS};
use crate::user_ptr::ReadVecError;

const MSG_NOERROR: u64 = 0o10000;
const MSG_EXCEPT: u64 = 0o20000;
const MSG_COPY: u64 = 0o40000;

const MSG_STAT: u64 = 11;
const MSG_INFO: u64 = 12;
const MSG_STAT_ANY: u64 = 13;

/// The type in front of a message's bytes.
const KIND_BYTES: u64 = 8;

/// `msgget(key, flags)`.
pub(in crate::process::linux) fn sys_msgget(key: u64, flags: u64) -> u64 {
    match msg::get(caller(), &wanted(key, flags)) {
        Ok(id) => id as u64,
        Err(error) => refused(error),
    }
}

/// How long a call with `flags` waits.
fn wait(flags: u64) -> Option<Until> {
    (flags & IPC_NOWAIT == 0).then_some(Until::Forever)
}

/// `msgsnd(id, message, len, flags)`.
pub(in crate::process::linux) fn sys_msgsnd(id: u64, from: u64, len: u64, flags: u64) -> u64 {
    answer(send(id, from, len, flags))
}

fn send(id: u64, from: u64, len: u64, flags: u64) -> Result<u64, u64> {
    let id = id_of(id)?;
    if len > SIZE_MAX as u64 {
        return Err(err(EINVAL));
    }
    let kind = user_ptr::try_read::<u64>(from).map_err(|_| err(EFAULT))? as i64;
    if kind < 1 {
        return Err(err(EINVAL));
    }
    let data = from.checked_add(KIND_BYTES).ok_or(err(EFAULT))?;
    let data = user_ptr::try_read_vec(data, len as usize).map_err(|error| {
        err(match error {
            ReadVecError::Fault => EFAULT,
            ReadVecError::NoMemory => ENOMEM,
        })
    })?;
    msg::send(caller(), id, Message { kind, data }, wait(flags)).map_err(refused)?;
    Ok(0)
}

/// `msgrcv(id, message, max, type, flags)`: how many bytes it had.
pub(in crate::process::linux) fn sys_msgrcv(
    id: u64,
    to: u64,
    max: u64,
    kind: u64,
    flags: u64,
) -> u64 {
    answer(receive(id, to, max, kind as i64, flags))
}

fn receive(id: u64, to: u64, max: u64, kind: i64, flags: u64) -> Result<u64, u64> {
    let id = id_of(id)?;
    if (max as i64) < 0 {
        return Err(err(EINVAL));
    }
    if flags & MSG_COPY != 0 {
        // For checkpoints, which Linux need not be built with either.
        return Err(err(ENOSYS));
    }
    let pick = match kind {
        0 => Pick::Any,
        1.. if flags & MSG_EXCEPT != 0 => Pick::Not(kind),
        1.. => Pick::Kind(kind),
        _ => Pick::LowestTo(kind.checked_neg().unwrap_or(i64::MAX)),
    };
    let max = usize::try_from(max).unwrap_or(usize::MAX);
    let fits = (max, flags & MSG_NOERROR != 0);
    let message = msg::receive(caller(), id, pick, fits, wait(flags)).map_err(refused)?;
    user_ptr::try_write(to, message.kind as u64)
        .and_then(|()| user_ptr::try_copy_to(to.wrapping_add(KIND_BYTES), &message.data))
        .map_err(|_| err(EFAULT))?;
    Ok(message.data.len() as u64)
}

/// `msgctl(id, command, argument)`.
pub(in crate::process::linux) fn sys_msgctl(id: u64, command: u64, argument: u64) -> u64 {
    answer(control(id, command as u32 as u64, argument))
}

fn control(id: u64, command: u64, argument: u64) -> Result<u64, u64> {
    let id = id_of(id)?;
    match command {
        IPC_INFO => limits([0, 0, 0]).put(argument)?,
        MSG_INFO => {
            let usage = msg::usage(caller()).map_err(refused)?;
            limits([usage.queues, usage.messages, usage.bytes]).put(argument)?;
        }
        IPC_STAT => return stat(Which::Id(id), argument).map(|_| 0),
        MSG_STAT => return stat(place(id, false), argument),
        MSG_STAT_ANY => return stat(place(id, true), argument),
        IPC_SET => {
            let (owner, mode) = read_owner(argument)?;
            let capacity =
                user_ptr::try_read_field::<u64>(argument, 88).map_err(|_| err(EFAULT))?;
            let capacity = usize::try_from(capacity).unwrap_or(usize::MAX);
            msg::hand_over(caller(), id, owner, mode, Some(capacity)).map_err(refused)?;
            return Ok(0);
        }
        IPC_RMID => return msg::remove(caller(), id).map(|()| 0).map_err(refused),
        _ => return Err(err(EINVAL)),
    }
    Ok(msg::usage(caller()).map_err(refused)?.highest as u64)
}

/// `struct msqid64_ds` of the queue `which`, and its id.
fn stat(which: Which, to: u64) -> Result<u64, u64> {
    let stat = msg::stat(caller(), which).map_err(refused)?;
    Record::default()
        .perm(&stat.header, u32::from(stat.header.mode))
        .longs(&[
            stat.sent.at as u64,
            stat.received.at as u64,
            stat.header.changed as u64,
            stat.bytes as u64,
            stat.messages as u64,
            stat.capacity as u64,
        ])
        .ints(&[stat.sent.pid as u32, stat.received.pid as u32])
        .longs(&[0, 0])
        .put(to)?;
    Ok(stat.header.id as u64)
}

/// `struct msginfo`; `MSG_INFO` puts how many queues, messages and bytes there
/// are in fields that else say nothing of use.
fn limits([queues, messages, bytes]: [usize; 3]) -> Record {
    Record::default().ints(&[
        queues as u32,
        messages as u32,
        SIZE_MAX as u32,
        BYTES_MAX as u32,
        USER_OBJECTS as u32,
        // The size and number of segments are of an older memory for messages.
        0,
        bytes as u32,
        0,
    ])
}
