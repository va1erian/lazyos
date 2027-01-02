//! `shmget`, `shmat`, `shmdt` and `shmctl`.

use super::*;
use crate::ipc::sysv::shm::{self, Stat};
use crate::ipc::sysv::{Which, USER_OBJECTS};
use crate::mem::vma::{self, Prot};
use crate::mem::{active_space, PAGE_SIZE};
use crate::process::linux::mem::{first_free_range, Mapping};
use crate::process::linux::{mmapfile, mmapvfs, MMAP_LIMIT};

const SHM_HUGETLB: u64 = 0o4000;

const SHM_RDONLY: u64 = 0o10000;
const SHM_RND: u64 = 0o20000;
const SHM_REMAP: u64 = 0o40000;
const SHM_EXEC: u64 = 0o100000;

const SHM_LOCK: u64 = 11;
const SHM_UNLOCK: u64 = 12;
const SHM_STAT: u64 = 13;
const SHM_INFO: u64 = 14;
const SHM_STAT_ANY: u64 = 15;

/// What the mode of a segment says beside who may use it.
const SHM_DEST: u32 = 0o1000;
const SHM_LOCKED: u32 = 0o2000;

/// Most segments an address space has attached, four times as many as a user may
/// make. Nobody is charged for having one there, each takes kernel memory, and
/// `mem::vma` looks at all of them when one goes.
const ATTACHED_MAX: usize = 256;

/// `shmget(key, size, flags)`.
pub(in crate::process::linux) fn sys_shmget(key: u64, size: u64, flags: u64) -> u64 {
    if flags & SHM_HUGETLB != 0 {
        // There are no huge pages to have.
        return err(EINVAL);
    }
    match shm::get(caller(), &wanted(key, flags), size) {
        Ok(id) => id as u64,
        Err(error) => refused(error),
    }
}

/// `shmat(id, address, flags)`: the address it is at.
pub(in crate::process::linux) fn sys_shmat(id: u64, address: u64, flags: u64) -> u64 {
    answer(attach(id, address, flags))
}

fn attach(id: u64, address: u64, flags: u64) -> Result<u64, u64> {
    let id = id_of(id)?;
    let base = match address {
        0 if flags & SHM_REMAP != 0 => return Err(err(EINVAL)),
        0 => None,
        _ if flags & SHM_RND != 0 => match address & !(PAGE_SIZE - 1) {
            // Nobody asks for the null page, and a null pointer must not work.
            0 => return Err(err(EINVAL)),
            rounded => Some(rounded),
        },
        _ if address.is_multiple_of(PAGE_SIZE) => Some(address),
        _ => return Err(err(EINVAL)),
    };
    let (write, exec) = (flags & SHM_RDONLY == 0, flags & SHM_EXEC != 0);
    let table = active_space();
    if vma::segments_attached(table) >= ATTACHED_MAX {
        return Err(err(ENOMEM));
    }
    let attachment = shm::attach(caller(), id, write, exec).map_err(refused)?;
    let len = attachment.mapped_size();
    let base = match base {
        Some(base) => base,
        None => first_free_range(table, len).ok_or(err(ENOMEM))?,
    };
    let end = base
        .checked_add(len)
        .filter(|end| *end <= MMAP_LIMIT)
        .ok_or(err(if address == 0 { ENOMEM } else { EINVAL }))?;
    if flags & SHM_REMAP == 0 && !vma::find_range(table, base, end).is_empty() {
        return Err(err(EINVAL));
    }
    let mut prot = Prot::READ;
    if write {
        prot = prot | Prot::WRITE;
    }
    if exec {
        prot = prot | Prot::EXEC;
    }
    let spec = Mapping {
        table,
        base,
        end,
        prot,
        fixed: address != 0,
    };
    mmapfile::map_segment(&spec, attachment)?;
    Ok(base)
}

/// `shmdt(address)`: what `shmat` gave.
pub(in crate::process::linux) fn sys_shmdt(address: u64) -> u64 {
    let table = active_space();
    let Some(attached) = vma::segment_at(table, address) else {
        return err(EINVAL);
    };
    attached.segment.used_by_caller();
    for piece in attached.pieces {
        // Nothing in it is charged to the process.
        mmapvfs::unmap_vmas(table, piece.start, piece.end, false);
    }
    0
}

/// `shmctl(id, command, argument)`.
pub(in crate::process::linux) fn sys_shmctl(id: u64, command: u64, argument: u64) -> u64 {
    answer(control(id, command as u32 as u64, argument))
}

fn control(id: u64, command: u64, argument: u64) -> Result<u64, u64> {
    let id = id_of(id)?;
    match command {
        IPC_INFO => limits().put(argument)?,
        SHM_INFO => usage()?.put(argument)?,
        IPC_STAT => return stat(Which::Id(id), argument).map(|_| 0),
        SHM_STAT => return stat(place(id, false), argument),
        SHM_STAT_ANY => return stat(place(id, true), argument),
        IPC_SET => {
            let (owner, mode) = read_owner(argument)?;
            shm::hand_over(caller(), id, owner, mode).map_err(refused)?;
            return Ok(0);
        }
        IPC_RMID => return shm::remove(caller(), id).map(|()| 0).map_err(refused),
        SHM_LOCK | SHM_UNLOCK => {
            let locked = command == SHM_LOCK;
            return shm::set_locked(caller(), id, locked)
                .map(|()| 0)
                .map_err(refused);
        }
        _ => return Err(err(EINVAL)),
    }
    Ok(shm::usage(caller()).map_err(refused)?.highest as u64)
}

/// `struct shmid64_ds` of the segment `which`, and its id.
fn stat(which: Which, to: u64) -> Result<u64, u64> {
    let stat = shm::stat(caller(), which).map_err(refused)?;
    Record::default()
        .perm(&stat.header, mode(&stat))
        .longs(&[
            stat.size,
            stat.attached_at as u64,
            stat.detached_at as u64,
            stat.header.changed as u64,
        ])
        .ints(&[stat.creator as u32, stat.last as u32])
        .longs(&[stat.attached as u64, 0, 0])
        .put(to)?;
    Ok(stat.header.id as u64)
}

pub(super) fn mode(stat: &Stat) -> u32 {
    let mut mode = u32::from(stat.header.mode);
    if stat.removed {
        mode |= SHM_DEST;
    }
    if stat.locked {
        mode |= SHM_LOCKED;
    }
    mode
}

/// `struct shminfo64`.
fn limits() -> Record {
    let (most, each) = (shm::size_max(), USER_OBJECTS as u64);
    Record::default().longs(&[most, 1, each, each, most / PAGE_SIZE, 0, 0, 0, 0])
}

/// `struct shm_info`.
fn usage() -> Result<Record, u64> {
    let usage = shm::usage(caller()).map_err(refused)?;
    Ok(Record::default().ints(&[usage.segments as u32, 0]).longs(&[
        usage.size.div_ceil(PAGE_SIZE),
        usage.resident / PAGE_SIZE,
        0,
        0,
        0,
    ]))
}
