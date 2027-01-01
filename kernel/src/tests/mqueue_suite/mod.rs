//! POSIX message queues (docs/architecture/message-queues.md): the system
//! calls through the real dispatcher, tasks that really wait, `mq_notify`, and
//! the same queues through `os.lazy.mqueue.v1`.

use super::vfs_client::{code, published, Direct};
use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::ipc::mqueue::{self, Message, QUEUES_MAX, USER_BYTES, USER_QUEUES};
use crate::process;
use messenger_generated::os_lazy_mqueue_v1 as wire;

mod calls;
pub(super) mod notify;
mod service;
mod soak;
pub(super) mod waiting;

pub(super) const CASES: &[(&str, Test)] = &[
    ("mqueue_priority_order", calls::priority_order),
    ("mqueue_open_flags", calls::open_flags),
    ("mqueue_refusals", calls::refusals),
    ("mqueue_bad_pointers", calls::bad_pointers),
    ("mqueue_attributes", calls::attribute_calls),
    ("mqueue_permissions", calls::permissions),
    ("mqueue_outlives_its_name", calls::outlives_its_name),
    ("mqueue_limits", calls::limits),
    ("mqueue_no_descriptor", calls::no_descriptor),
    ("mqueue_poll", calls::poll),
    ("mqueue_timeouts", waiting::timeouts),
    (
        "mqueue_signal_before_the_park",
        waiting::signal_before_the_park,
    ),
    ("mqueue_receiver_wakes", waiting::receiver_wakes),
    ("mqueue_sender_wakes", waiting::sender_wakes),
    ("mqueue_notify_signals_once", notify::signals_once),
    ("mqueue_notify_registration", notify::registration),
    ("mqueue_notify_ends_with_close", notify::ends_with_close),
    ("mqueue_notify_validation", notify::validation),
    ("mqueue_notify_waiting_receiver", notify::waiting_receiver),
    (
        "mqueue_notify_interrupted_receiver",
        notify::interrupted_receiver,
    ),
    (
        "mqueue_notify_overtaken_receiver",
        notify::overtaken_receiver,
    ),
    ("mqueue_notify_forgets_the_dead", notify::forgets_the_dead),
    ("mqueue_service_methods", service::methods),
    ("mqueue_service_refusals", service::refusals),
    (
        "mqueue_service_acts_as_its_caller",
        service::acts_as_its_caller,
    ),
    ("mqueue_service_lists_in_pages", service::lists_in_pages),
    ("mqueue_service_waits", service::waits),
    ("mqueue_soak_messages", soak::messages),
    ("mqueue_soak_queues", soak::queues),
    ("mqueue_soak_waiters", soak::waiters),
    ("mqueue_soak_service", soak::through_messenger),
];

const MQ_OPEN: u64 = 240;
const MQ_UNLINK: u64 = 241;
const MQ_SEND: u64 = 242;
const MQ_RECEIVE: u64 = 243;
const MQ_NOTIFY: u64 = 244;
const MQ_GETSETATTR: u64 = 245;

const O_RDONLY: u64 = 0;
const O_WRONLY: u64 = 1;
const O_RDWR: u64 = 2;
const O_CREAT: u64 = 0o100;
const O_EXCL: u64 = 0o200;
const O_NONBLOCK: u64 = 0o4000;

const EPERM: u64 = 1;
const ENOENT: u64 = 2;
const EINTR: u64 = 4;
const EBADF: u64 = 9;
const EAGAIN: u64 = 11;
const EACCES: u64 = 13;
const EFAULT: u64 = 14;
const EBUSY: u64 = 16;
const EEXIST: u64 = 17;
const EINVAL: u64 = 22;
const EMFILE: u64 = 24;
const ENOSPC: u64 = 28;
const ENAMETOOLONG: u64 = 36;
const EMSGSIZE: u64 = 90;
const ETIMEDOUT: u64 = 110;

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

/// Run `body` as the kernel task with no queue about, and see that it leaves
/// none.
fn world(body: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    task::signal::harness::reset();
    crate::fs::install_abi_ramfs_for_test();
    close_all();
    credentials::set(task::KERNEL_TASK, Cred::ROOT);
    let result = body();
    task::harness::switch_current(task::KERNEL_TASK);
    credentials::set(task::KERNEL_TASK, Cred::ROOT);
    close_all();
    for name in mqueue::list(root(), "", QUEUES_MAX).unwrap_or_default() {
        let _ = mqueue::remove(root(), &name);
    }
    task::harness::reset();
    result?;
    for uid in [0, USER.uid, OTHER.uid] {
        let left = mqueue::usage(uid);
        check!(left == (0, 0), "user {uid} left {left:?}");
    }
    Ok(())
}

fn close_all() {
    for fd in 3..task::harness::fd_table_len() {
        let _ = task::fd_close(fd);
    }
}

fn root() -> crate::fs::vfs::Id {
    crate::fs::vfs::Id::ROOT
}

/// A system call's value, or its errno.
fn sys(nr: u64, args: &[u64]) -> Result<u64, u64> {
    let mut all = [0u64; 6];
    all[..args.len()].copy_from_slice(args);
    let got = process::linux::dispatch_args6_for_test(nr, all);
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

fn c(text: &str) -> Vec<u8> {
    let mut bytes = Vec::from(text.as_bytes());
    bytes.push(0);
    bytes
}

/// `mq_open`; `limits` are `mq_maxmsg` and `mq_msgsize`.
fn open(name: &str, flags: u64, mode: u64, limits: Option<(i64, i64)>) -> Result<u64, u64> {
    let attr = limits.map(|(messages, size)| [0, messages, size, 0, 0, 0, 0, 0i64]);
    let attr = attr.as_ref().map_or(0, |attr| attr.as_ptr() as u64);
    sys(MQ_OPEN, &[c(name).as_ptr() as u64, flags, mode, attr])
}

/// A new queue, open both ways.
fn make(name: &str, messages: i64, size: i64) -> Result<u64, String> {
    open(
        name,
        O_CREAT | O_EXCL | O_RDWR,
        0o600,
        Some((messages, size)),
    )
    .map_err(|error| format!("mq_open {name}: errno {error}"))
}

fn unlink(name: &str) -> Result<u64, u64> {
    sys(MQ_UNLINK, &[c(name).as_ptr() as u64])
}

fn close(fd: u64) -> Result<u64, u64> {
    sys(3, &[fd])
}

fn send_until(fd: u64, data: &[u8], priority: u32, until: Option<[i64; 2]>) -> Result<u64, u64> {
    let until = until.as_ref().map_or(0, |until| until.as_ptr() as u64);
    let (data, len) = (data.as_ptr() as u64, data.len() as u64);
    sys(MQ_SEND, &[fd, data, len, u64::from(priority), until])
}

fn send(fd: u64, data: &[u8], priority: u32) -> Result<u64, u64> {
    send_until(fd, data, priority, None)
}

/// The priority and bytes of the next message, with room for `room`.
fn receive_until(fd: u64, room: usize, until: Option<[i64; 2]>) -> Result<(u32, Vec<u8>), u64> {
    let until = until.as_ref().map_or(0, |until| until.as_ptr() as u64);
    let mut data = alloc::vec![0u8; room];
    let mut priority = u32::MAX;
    let args = [
        fd,
        data.as_mut_ptr() as u64,
        room as u64,
        &mut priority as *mut u32 as u64,
        until,
    ];
    let len = sys(MQ_RECEIVE, &args)?;
    data.truncate(len as usize);
    Ok((priority, data))
}

fn receive(fd: u64, room: usize) -> Result<(u32, Vec<u8>), u64> {
    receive_until(fd, room, None)
}

/// `mq_getattr`: flags, messages, size, waiting.
fn attributes(fd: u64) -> Result<[i64; 4], u64> {
    let mut attr = [-1i64; 8];
    sys(MQ_GETSETATTR, &[fd, 0, attr.as_mut_ptr() as u64])?;
    Ok([attr[0], attr[1], attr[2], attr[3]])
}

fn errno(error: u64) -> String {
    format!("errno {error}")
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
