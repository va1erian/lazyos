//! System V IPC (docs/architecture/sysv-ipc.md): the system calls through the
//! real dispatcher, calls that really wait, processes that end, and the same
//! objects through `os.lazy.sysvipc.v1`.

use core::sync::atomic::{AtomicU64, Ordering};

use super::ext2_suite::data_fds::filemap::Space;
use super::mqueue_suite::waiting::give_way_until;
use super::vfs_client::{code, published, Direct};
use super::*;
use crate::fs::vfs::Id;
use crate::ipc::credentials::{self, Cred};
use crate::ipc::sysv::{msg, sem, shm};
use crate::process;
use crate::task::wait::WaitQueue;
use crate::task::{PriorityClass, WaitKind};
use messenger_generated::os_lazy_sysvipc_v1 as wire;

mod crowd;
mod mappings;
mod queues;
mod segments;
mod semaphores;
mod service;
mod soak;
mod undo;
mod waiting;

pub(super) const CASES: &[(&str, Test)] = &[
    ("sysv_shm_two_processes", segments::two_processes),
    ("sysv_shm_refusals", segments::refusals),
    ("sysv_shm_permissions", segments::permissions),
    ("sysv_shm_ownership", segments::ownership),
    ("sysv_shm_limits", segments::limits),
    ("sysv_shm_listing", segments::listing),
    ("sysv_shm_addresses", mappings::addresses),
    ("sysv_shm_attached_often", mappings::many),
    ("sysv_shm_read_only", mappings::read_only),
    ("sysv_shm_fork", mappings::fork),
    ("sysv_shm_pieces", mappings::pieces),
    ("sysv_shm_scattered", mappings::scattered),
    ("sysv_shm_removed_in_use", mappings::removed_in_use),
    ("sysv_msg_types", queues::types),
    ("sysv_msg_sizes", queues::sizes),
    ("sysv_msg_capacity", queues::capacity),
    ("sysv_msg_refusals", queues::refusals),
    ("sysv_msg_permissions", queues::permissions),
    ("sysv_sem_values", semaphores::values),
    ("sysv_sem_all_or_none", semaphores::all_or_none),
    ("sysv_sem_refusals", semaphores::refusals),
    ("sysv_sem_permissions", semaphores::permissions),
    ("sysv_sem_undo", undo::process_ends),
    ("sysv_sem_undo_edges", undo::edges),
    ("sysv_sem_undo_swept", undo::swept),
    ("sysv_sem_waits_for_enough", waiting::semaphore_rises),
    ("sysv_sem_waits_for_zero", waiting::semaphore_zero),
    ("sysv_sem_waits_are_cheap", waiting::left_alone),
    ("sysv_sem_crowd", crowd::in_turns),
    ("sysv_sem_timeouts", waiting::timeouts),
    ("sysv_msg_waits", waiting::queue),
    ("sysv_waits_end_with_the_object", waiting::removed),
    ("sysv_waits_end_with_a_signal", waiting::interrupted),
    ("sysv_waits_lose_their_right", waiting::right_taken_away),
    ("sysv_service_segments", service::segments),
    ("sysv_service_queues", service::queues),
    ("sysv_service_semaphores", service::semaphores),
    ("sysv_service_refusals", service::refusals),
    (
        "sysv_service_acts_as_its_caller",
        service::acts_as_its_caller,
    ),
    ("sysv_service_lists_in_pages", service::lists_in_pages),
    ("sysv_soak_segments", soak::segments),
    ("sysv_soak_queue", soak::queue),
    ("sysv_soak_hand_over", soak::hand_over),
    ("sysv_soak_undo", soak::undo),
    ("sysv_soak_service", soak::through_messenger),
];

const SHMGET: u64 = 29;
const SHMAT: u64 = 30;
const SHMCTL: u64 = 31;
const SHMDT: u64 = 67;
const SEMGET: u64 = 64;
const SEMOP: u64 = 65;
const SEMCTL: u64 = 66;
const SEMTIMEDOP: u64 = 220;
const MSGGET: u64 = 68;
const MSGSND: u64 = 69;
const MSGRCV: u64 = 70;
const MSGCTL: u64 = 71;

const CREAT: u64 = 0o1000;
const EXCL: u64 = 0o2000;
const NOWAIT: u64 = 0o4000;
const RMID: u64 = 0;
const SET: u64 = 1;
const STAT: u64 = 2;
const INFO: u64 = 3;

const EPERM: u64 = 1;
const ENOENT: u64 = 2;
const E2BIG: u64 = 7;
const EAGAIN: u64 = 11;
const EACCES: u64 = 13;
const EFAULT: u64 = 14;
const EEXIST: u64 = 17;
const EINVAL: u64 = 22;
const EFBIG: u64 = 27;
const ENOSPC: u64 = 28;
const ERANGE: u64 = 34;
const ENOSYS: u64 = 38;
const ENOMEM: u64 = 12;
const ENOMSG: u64 = 42;
const EIDRM: u64 = 43;
const ETIMEDOUT: u64 = 110;

const PAGE: u64 = crate::mem::PAGE_SIZE;

const USER: Cred = Cred {
    uid: 1000,
    gid: 1000,
    ..Cred::ROOT
};
const OTHER: Cred = Cred {
    uid: 1001,
    gid: 1001,
    ..Cred::ROOT
};

/// Run `body` as the kernel task with no object about, and see that it leaves
/// no process with something to undo.
fn world(body: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    task::signal::harness::reset();
    crate::fs::install_abi_ramfs_for_test();
    become_user(Cred::ROOT);
    clear();
    let result = body();
    task::harness::switch_current(task::KERNEL_TASK);
    become_user(Cred::ROOT);
    clear();
    task::harness::reset();
    result?;
    let left = (
        shm::usage(Id::ROOT).map(|usage| usage.segments),
        msg::usage(Id::ROOT).map(|usage| usage.queues),
        sem::usage(Id::ROOT).map(|usage| usage.sets),
    );
    check!(left == (Ok(0), Ok(0), Ok(0)), "left {left:?}");
    check!(sem::undo_entries() == 0, "left something to undo");
    Ok(())
}

fn clear() {
    for stat in shm::list(Id::ROOT).unwrap_or_default() {
        let _ = shm::remove(Id::ROOT, stat.header.id);
    }
    for stat in msg::list(Id::ROOT).unwrap_or_default() {
        let _ = msg::remove(Id::ROOT, stat.header.id);
    }
    for stat in sem::list(Id::ROOT).unwrap_or_default() {
        let _ = sem::remove(Id::ROOT, stat.header.id);
    }
}

fn become_user(cred: Cred) {
    credentials::set(task::current(), cred);
}

/// A system call's value, or its errno.
fn sys(nr: u64, args: &[u64]) -> Result<u64, u64> {
    let mut all = [0u64; 6];
    all[..args.len()].copy_from_slice(args);
    result_of(process::linux::dispatch_args6_for_test(nr, all))
}

fn result_of(got: u64) -> Result<u64, u64> {
    match got as i64 {
        -4095..=-1 => Err(got.wrapping_neg()),
        _ => Ok(got),
    }
}

/// [`sys`] with the checks of user pointers on.
fn sys_checked(nr: u64, args: &[u64]) -> Result<u64, u64> {
    let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
    let result = sys(nr, args);
    crate::user_ptr::set_trust_kernel_pointers(trusted);
    result
}

fn errno(error: u64) -> String {
    format!("errno {error}")
}

/// Every call of `cases` has to give what stands beside it.
fn expect(cases: &[(&str, Result<u64, u64>, Result<u64, u64>)]) -> Result<(), String> {
    for (what, got, want) in cases {
        check!(got == want, "{what} gave {got:?}, not {want:?}");
    }
    Ok(())
}

fn field32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn field64(bytes: &[u8], at: usize) -> u64 {
    u64::from(field32(bytes, at)) | u64::from(field32(bytes, at + 4)) << 32
}

/// A `*ctl` call that fills a structure: what it returned and the bytes.
fn fill(nr: u64, id: u64, command: u64) -> Result<(u64, Vec<u8>), u64> {
    let mut bytes = alloc::vec![0xEE; 160];
    let to = bytes.as_mut_ptr() as u64;
    let args = match nr {
        SEMCTL => [id, 0, command, to],
        _ => [id, command, to, 0],
    };
    Ok((sys(nr, &args)?, bytes))
}

/// `IPC_SET` with another owner, group and mode; the other fields as they are.
fn set_owner(nr: u64, id: u64, owner: (u32, u32), mode: u32) -> Result<u64, u64> {
    let (_, mut bytes) = fill(nr, id, STAT)?;
    bytes[4..8].copy_from_slice(&owner.0.to_le_bytes());
    bytes[8..12].copy_from_slice(&owner.1.to_le_bytes());
    bytes[20..24].copy_from_slice(&mode.to_le_bytes());
    let from = bytes.as_ptr() as u64;
    match nr {
        SEMCTL => sys(nr, &[id, 0, SET, from]),
        _ => sys(nr, &[id, SET, from]),
    }
}

/// `semop`; each operation is a semaphore, a change and flags.
fn semop(id: u64, ops: &[(u16, i16, u16)]) -> Result<u64, u64> {
    let bytes = op_bytes(ops);
    sys(SEMOP, &[id, bytes.as_ptr() as u64, ops.len() as u64])
}

fn op_bytes(ops: &[(u16, i16, u16)]) -> Vec<u8> {
    ops.iter()
        .flat_map(|&(index, change, flags)| [index, change as u16, flags])
        .flat_map(u16::to_le_bytes)
        .collect()
}

const GETVAL: u64 = 12;
const GETNCNT: u64 = 14;
const GETZCNT: u64 = 15;
const SETVAL: u64 = 16;
const SEM_UNDO: u16 = 0o10000;
const SEM_NOWAIT: u16 = NOWAIT as u16;

/// `semctl` with a plain argument.
fn semctl(id: u64, index: u64, command: u64, argument: u64) -> Result<u64, u64> {
    sys(SEMCTL, &[id, index, command, argument])
}

/// A new set of `count` semaphores that anyone may use.
fn new_set(count: u64) -> Result<u64, String> {
    sys(SEMGET, &[0, count, 0o666]).map_err(errno)
}

fn send(id: u64, kind: i64, data: &[u8], flags: u64) -> Result<u64, u64> {
    let mut message = Vec::from(kind.to_le_bytes());
    message.extend_from_slice(data);
    let from = message.as_ptr() as u64;
    sys(MSGSND, &[id, from, data.len() as u64, flags])
}

/// The type and bytes of the message, with room for `room`.
fn receive(id: u64, room: usize, kind: i64, flags: u64) -> Result<(i64, Vec<u8>), u64> {
    let mut message = alloc::vec![0u8; 8 + room];
    let to = message.as_mut_ptr() as u64;
    let len = sys(MSGRCV, &[id, to, room as u64, kind as u64, flags])?;
    let kind = field64(&message, 0) as i64;
    message.truncate(8 + len as usize);
    Ok((kind, message.split_off(8)))
}

/// A new queue that anyone may use.
fn new_queue() -> Result<u64, String> {
    sys(MSGGET, &[0, 0o666]).map_err(errno)
}

/// A system call that another task makes: its number, its arguments, and what
/// it gave.
static CALL: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
static RETURNED: AtomicU64 = AtomicU64::new(0);
const PENDING: u64 = u64::MAX;
static PARKED: WaitQueue = WaitQueue::new(WaitKind::Sleep);

/// Makes the call of [`CALL`] and waits for the harness to end it.
extern "C" fn caller() -> ! {
    crate::arch::irq::disable();
    let args = core::array::from_fn(|index| CALL[index + 1].load(Ordering::Acquire));
    let nr = CALL[0].load(Ordering::Acquire);
    let got = process::linux::dispatch_args6_for_test(nr, args);
    RETURNED.store(got, Ordering::Release);
    loop {
        crate::arch::irq::disable();
        PARKED.wait_ns(task::current(), None);
    }
}

fn returned() -> bool {
    RETURNED.load(Ordering::Acquire) != PENDING
}

/// Have a task of its own make the call `nr`, and run `body` with its slot
/// meanwhile, which sees to it that the call ends. Gives what it gave; the task
/// has ended, as a process does.
fn beside(
    nr: u64,
    args: &[u64],
    body: impl FnOnce(usize) -> Result<(), String>,
) -> Result<Result<u64, u64>, String> {
    for (index, place) in CALL[1..].iter().enumerate() {
        place.store(args.get(index).copied().unwrap_or(0), Ordering::Release);
    }
    CALL[0].store(nr, Ordering::Release);
    RETURNED.store(PENDING, Ordering::Release);
    let slot = task::kthread::spawn_kernel_thread("sysv", caller, PriorityClass::Normal)
        .map_err(|error| format!("spawn: {error}"))?;
    let result = body(slot).and_then(|()| give_way_until("the call", returned));
    task::harness::finish(slot, 0);
    PARKED.notify_all();
    result?;
    Ok(result_of(RETURNED.load(Ordering::Acquire)))
}

type Client = wire::Client<Direct>;

fn with_client(body: impl FnOnce(&Client) -> Result<(), String>) -> Result<(), String> {
    published(|| match Client::try_connect(Direct) {
        Ok(client) => body(&client),
        Err(error) => Err(format!("connect: {}", error.message())),
    })
}

fn say(error: libmessenger::client::CallError) -> String {
    String::from(error.message())
}
