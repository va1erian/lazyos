//! `semget`, `semop`, `semtimedop` and `semctl`.

use super::*;
use crate::ipc::sysv::sem::{self, Op, OPS_MAX, SET_MAX, VALUE_MAX};
use crate::ipc::sysv::{Which, USER_OBJECTS};

const SEM_UNDO: u16 = 0o10000;

const GETPID: u64 = 11;
const GETVAL: u64 = 12;
const GETALL: u64 = 13;
const GETNCNT: u64 = 14;
const GETZCNT: u64 = 15;
const SETVAL: u64 = 16;
const SETALL: u64 = 17;
const SEM_STAT: u64 = 18;
const SEM_INFO: u64 = 19;
const SEM_STAT_ANY: u64 = 20;

/// `struct sembuf`: the semaphore, the change and the flags, 16 bits each.
const OP_BYTES: usize = 6;

/// `semget(key, count, flags)`.
pub(in crate::process::linux) fn sys_semget(key: u64, count: u64, flags: u64) -> u64 {
    let Ok(count) = usize::try_from(count as i32) else {
        return err(EINVAL);
    };
    match sem::get(caller(), &wanted(key, flags), count) {
        Ok(id) => id as u64,
        Err(error) => refused(error),
    }
}

/// `semtimedop(id, operations, count, timeout)`; `semop` has no timeout.
pub(in crate::process::linux) fn sys_semtimedop(
    id: u64,
    ops: u64,
    count: u64,
    timeout: u64,
) -> u64 {
    answer(operate(id, ops, count, timeout))
}

fn operate(id: u64, from: u64, count: u64, timeout: u64) -> Result<u64, u64> {
    let until = until(timeout)?;
    let id = id_of(id)?;
    if count == 0 {
        return Err(err(EINVAL));
    }
    if count > OPS_MAX as u64 {
        return Err(err(E2BIG));
    }
    let bytes = user_ptr::try_read_vec(from, count as usize * OP_BYTES).map_err(|_| err(EFAULT))?;
    let ops = bytes.as_chunks().0.iter().map(read_op).collect();
    sem::operate(caller(), id, ops, until).map_err(refused)?;
    Ok(0)
}

fn read_op(bytes: &[u8; OP_BYTES]) -> Op {
    let field = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    let flags = field(4);
    Op {
        index: field(0),
        change: field(2) as i16,
        nowait: u64::from(flags) & IPC_NOWAIT != 0,
        undo: flags & SEM_UNDO != 0,
    }
}

/// `semctl(id, semaphore, command, argument)`.
pub(in crate::process::linux) fn sys_semctl(
    id: u64,
    semaphore: u64,
    command: u64,
    argument: u64,
) -> u64 {
    answer(control(id, semaphore, command as u32 as u64, argument))
}

fn control(id: u64, semaphore: u64, command: u64, argument: u64) -> Result<u64, u64> {
    let id = id_of(id)?;
    match command {
        IPC_INFO => limits(None).put(argument)?,
        SEM_INFO => {
            let usage = sem::usage(caller()).map_err(refused)?;
            limits(Some(usage)).put(argument)?;
        }
        IPC_STAT => return stat(Which::Id(id), argument).map(|_| 0),
        SEM_STAT => return stat(place(id, false), argument),
        SEM_STAT_ANY => return stat(place(id, true), argument),
        IPC_SET => {
            let (owner, mode) = read_owner(argument)?;
            sem::hand_over(caller(), id, owner, mode).map_err(refused)?;
            return Ok(0);
        }
        IPC_RMID => return sem::remove(caller(), id).map(|()| 0).map_err(refused),
        GETALL => return get_all(id, argument),
        SETALL => return set_all(id, argument),
        SETVAL => {
            let index = usize::try_from(semaphore as i32).map_err(|_| err(EINVAL))?;
            let value = u16::try_from(argument as i32)
                .ok()
                .filter(|value| *value <= VALUE_MAX)
                .ok_or(err(ERANGE))?;
            sem::write(caller(), id, index, &[value]).map_err(refused)?;
            return Ok(0);
        }
        GETPID | GETVAL | GETNCNT | GETZCNT => return get_one(id, semaphore, command),
        _ => return Err(err(EINVAL)),
    }
    Ok(sem::usage(caller()).map_err(refused)?.highest as u64)
}

fn get_one(id: i32, semaphore: u64, command: u64) -> Result<u64, u64> {
    let all = sem::read(caller(), id).map_err(refused)?;
    let semaphore = usize::try_from(semaphore as i32)
        .ok()
        .and_then(|index| all.get(index))
        .ok_or(err(EINVAL))?;
    Ok(match command {
        GETPID => semaphore.pid as u64,
        GETVAL => u64::from(semaphore.value),
        GETNCNT => semaphore.waiting_rise as u64,
        _ => semaphore.waiting_zero as u64,
    })
}

fn get_all(id: i32, to: u64) -> Result<u64, u64> {
    let all = sem::read(caller(), id).map_err(refused)?;
    let values: Vec<u8> = all
        .iter()
        .flat_map(|semaphore| semaphore.value.to_le_bytes())
        .collect();
    user_ptr::try_copy_to(to, &values).map_err(|_| err(EFAULT))?;
    Ok(0)
}

fn set_all(id: i32, from: u64) -> Result<u64, u64> {
    let count = sem::count(caller(), id).map_err(refused)?;
    let bytes = user_ptr::try_read_vec(from, count * 2).map_err(|_| err(EFAULT))?;
    let values: Vec<u16> = bytes
        .as_chunks()
        .0
        .iter()
        .map(|bytes| u16::from_le_bytes(*bytes))
        .collect();
    sem::write(caller(), id, 0, &values).map_err(refused)?;
    Ok(0)
}

/// `struct semid64_ds` of the set `which`, and its id.
fn stat(which: Which, to: u64) -> Result<u64, u64> {
    let stat = sem::stat(caller(), which).map_err(refused)?;
    Record::default()
        .perm(&stat.header, u32::from(stat.header.mode))
        .longs(&[
            stat.operated as u64,
            0,
            stat.header.changed as u64,
            0,
            stat.count as u64,
            0,
            0,
        ])
        .put(to)?;
    Ok(stat.header.id as u64)
}

/// `struct seminfo`; `SEM_INFO` has how many sets and semaphores there are in
/// two fields that else say nothing of use.
fn limits(usage: Option<sem::Usage>) -> Record {
    let sets = USER_OBJECTS as u32;
    let all = (USER_OBJECTS * SET_MAX) as u32;
    let (used_sets, used) = usage.map_or((0, 0), |usage| (usage.sets, usage.semaphores));
    Record::default().ints(&[
        all,
        sets,
        all,
        all,
        SET_MAX as u32,
        OPS_MAX as u32,
        OPS_MAX as u32,
        used_sets as u32,
        u32::from(VALUE_MAX),
        used as u32,
    ])
}
