//! `/proc/sysvipc` and the limits in `/proc/sys/kernel`, for `ipcs` and for
//! programs that ask how much they may have.

use alloc::format;
use alloc::string::String;

use super::{caller, shm::mode};
use crate::ipc::sysv::{msg, sem, shm, USER_OBJECTS};
use crate::mem::PAGE_SIZE;

/// The paths this module answers.
pub(in crate::process::linux) const FILES: &[&str] = &[
    "/proc/sysvipc/msg",
    "/proc/sysvipc/sem",
    "/proc/sysvipc/shm",
    "/proc/sys/kernel/msgmax",
    "/proc/sys/kernel/msgmnb",
    "/proc/sys/kernel/msgmni",
    "/proc/sys/kernel/sem",
    "/proc/sys/kernel/shmall",
    "/proc/sys/kernel/shmmax",
    "/proc/sys/kernel/shmmni",
];

/// The text of the file at `path`, if this module answers it. How many objects
/// there may be is what one user may make.
pub(in crate::process::linux) fn contents(path: &str) -> Option<String> {
    Some(match path {
        "/proc/sysvipc/msg" => queues(),
        "/proc/sysvipc/sem" => sets(),
        "/proc/sysvipc/shm" => segments(),
        "/proc/sys/kernel/msgmax" => format!("{}\n", msg::SIZE_MAX),
        "/proc/sys/kernel/msgmnb" => format!("{}\n", msg::BYTES_MAX),
        "/proc/sys/kernel/msgmni" | "/proc/sys/kernel/shmmni" => format!("{USER_OBJECTS}\n"),
        "/proc/sys/kernel/sem" => format!(
            "{}\t{}\t{}\t{USER_OBJECTS}\n",
            sem::SET_MAX,
            sem::SET_MAX * USER_OBJECTS,
            sem::OPS_MAX
        ),
        "/proc/sys/kernel/shmall" => format!("{}\n", shm::size_max() / PAGE_SIZE),
        "/proc/sys/kernel/shmmax" => format!("{}\n", shm::size_max()),
        _ => return None,
    })
}

/// A heading, and a line for each of `all`. A caller whose label does not cover
/// System V IPC sees none.
fn listing<T>(heading: &str, all: Option<&[T]>, line: impl Fn(&T) -> String) -> String {
    let mut text = String::from(heading);
    for item in all.unwrap_or_default() {
        text.push_str(&line(item));
    }
    text
}

fn queues() -> String {
    listing(
        "       key      msqid perms      cbytes       qnum lspid lrpid   uid   gid  cuid  cgid      stime      rtime      ctime\n",
        msg::list(caller()).ok().as_deref(),
        |queue| {
            let head = &queue.header;
            format!(
                "{:>10} {:>10}  {:>4o}  {:>10} {:>10} {:>5} {:>5} {:>5} {:>5} {:>5} {:>5} {:>10} {:>10} {:>10}\n",
                head.key, head.id, head.mode, queue.bytes, queue.messages, queue.sent.pid,
                queue.received.pid, head.uid, head.gid, head.creator_uid, head.creator_gid,
                queue.sent.at, queue.received.at, head.changed
            )
        },
    )
}

fn sets() -> String {
    listing(
        "       key      semid perms      nsems   uid   gid  cuid  cgid      otime      ctime\n",
        sem::list(caller()).ok().as_deref(),
        |set| {
            let head = &set.header;
            format!(
                "{:>10} {:>10}  {:>4o} {:>10} {:>5} {:>5} {:>5} {:>5} {:>10} {:>10}\n",
                head.key,
                head.id,
                head.mode,
                set.count,
                head.uid,
                head.gid,
                head.creator_uid,
                head.creator_gid,
                set.operated,
                head.changed
            )
        },
    )
}

fn segments() -> String {
    listing(
        "       key      shmid perms                  size  cpid  lpid nattch   uid   gid  cuid  cgid      atime      dtime      ctime                   rss                  swap\n",
        shm::list(caller()).ok().as_deref(),
        |segment| {
            let head = &segment.header;
            format!(
                "{:>10} {:>10}  {:>4o} {:>21} {:>5} {:>5}  {:>5} {:>5} {:>5} {:>5} {:>5} {:>10} {:>10} {:>10} {:>21} {:>21}\n",
                head.key, head.id, mode(segment), segment.size, segment.creator, segment.last,
                segment.attached, head.uid, head.gid, head.creator_uid, head.creator_gid,
                segment.attached_at, segment.detached_at, head.changed, segment.resident, 0
            )
        },
    )
}
