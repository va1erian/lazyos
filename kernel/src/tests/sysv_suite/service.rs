//! `os.lazy.sysvipc.v1`: the same objects through Messenger, answered as the
//! caller.

use super::segments::{attach, users};
use super::*;
use crate::ipc::kernel_services::sysvipc::{LIST_MAX, TRANSFER_MAX, WAIT_MAX_MS};
use crate::ipc::sysv::USER_OBJECTS;
use wire::{
    OBJECT_KIND_QUEUE, OBJECT_KIND_SEGMENT, OBJECT_KIND_SEMAPHORES, OPEN_MODE_CREATE,
    OPEN_MODE_CREATE_NEW, OPEN_MODE_EXISTING, SELECTION_ANY, SELECTION_EXACT, SELECTION_EXCEPT,
    SELECTION_LOWEST_UP_TO,
};

/// What one side writes the other has mapped.
pub fn segments() -> Result<(), String> {
    world(|| {
        with_client(|client| {
            let id = client
                .open_segment(77, 20_000, 0o640, OPEN_MODE_CREATE_NEW)
                .map_err(say)?;
            check!(sys(SHMGET, &[77, 0, 0]) == Ok(id as u64), "shmget");
            let space = Space::new()?;
            space.enter();
            let at = attach(id as u64, 0, 0).map_err(errno)?;
            client
                .write_segment(id, 4_090, b"across pages")
                .map_err(say)?;
            check!(space.load(at + 4_090, 12)? == b"across pages", "the map");
            space.store(at + 19_996, b"last")?;
            let end = client.read_segment(id, 19_990, 100).map_err(say)?;
            check!(end == b"\0\0\0\0\0\0last", "the end: {end:?}");
            check!(
                client.read_segment(id, 20_000, 1).map_err(say)?.is_empty(),
                "past it"
            );
            let whole = client
                .read_segment(id, 0, TRANSFER_MAX as u32)
                .map_err(say)?;
            check!(whole.len() == TRANSFER_MAX, "{} bytes", whole.len());
            client.write_segment(id, 0, &whole).map_err(say)?;

            let info = client.stat_segment(id).map_err(say)?;
            check!(
                (info.size, info.attached, info.removed) == (20_000, 1, false),
                "{info:?}"
            );
            check!(info.attached_at > 0 && info.detached_at == 0, "{info:?}");
            client
                .hand_over(OBJECT_KIND_SEGMENT, id, 5, 6, 0o400)
                .map_err(say)?;
            let object = client.describe(OBJECT_KIND_SEGMENT, id).map_err(say)?;
            check!(
                (object.id, object.key, object.mode) == (id, 77, 0o400),
                "{object:?}"
            );
            check!((object.uid, object.gid) == (5, 6), "{object:?}");
            check!(
                (object.creator_uid, object.creator_gid) == (0, 0),
                "{object:?}"
            );

            client.remove(OBJECT_KIND_SEGMENT, id).map_err(say)?;
            check!(client.stat_segment(id).map_err(say)?.removed, "not marked");
            check!(users(id as u64) == Ok(1), "{:?}", users(id as u64));
            drop(space);
            check!(code(client.stat_segment(id)) == EINVAL, "it stays");
            Ok(())
        })
    })
}

pub fn queues() -> Result<(), String> {
    world(|| {
        with_client(|client| {
            let id = client.open_queue(5, 0o600, OPEN_MODE_CREATE).map_err(say)?;
            let linux = id as u64;
            check!(sys(MSGGET, &[5, 0]) == Ok(linux), "msgget");
            for (kind, data) in [(3, "a"), (1, "b"), (2, "c"), (3, "d")] {
                client.send(id, kind, data.as_bytes(), 0).map_err(say)?;
            }
            check!(receive(linux, 8, 2, 0) == Ok((2, b"c".to_vec())), "Linux");
            for (select, kind, want) in [
                (SELECTION_EXACT, 3, (3, b"a")),
                (SELECTION_LOWEST_UP_TO, 3, (1, b"b")),
                (SELECTION_ANY, 0, (3, b"d")),
            ] {
                let got = client.receive(id, select, kind, 0).map_err(say)?;
                check!(
                    (got.message_type, &got.data[..]) == (want.0, want.1),
                    "{got:?}"
                );
            }
            check!(
                code(client.receive(id, SELECTION_ANY, 0, 0)) == ENOMSG,
                "empty"
            );
            check!(send(linux, 9, b"", 0) == Ok(0), "msgsnd");
            check!(
                code(client.receive(id, SELECTION_EXCEPT, 9, 0)) == ENOMSG,
                "but 9"
            );
            // The longest message fits a reply.
            let long = alloc::vec![0xA5; 8192];
            client.send(id, 1, &long, 0).map_err(say)?;
            client.set_queue_capacity(id, 9_000).map_err(say)?;
            let info = client.stat_queue(id).map_err(say)?;
            let sizes = (info.messages, info.bytes, info.capacity);
            check!(sizes == (2, 8192, 9_000), "{info:?}");
            check!(code(client.send(id, 1, &long, 0)) == EAGAIN, "over it");
            let got = client.receive(id, SELECTION_EXACT, 1, 0).map_err(say)?;
            check!(got.data == long, "{} bytes", got.data.len());

            // A wait of its own, ended by a Linux program.
            let mut message = Vec::from(4i64.to_le_bytes());
            message.extend_from_slice(b"late");
            let args = [linux, message.as_ptr() as u64, 4, 0];
            let mut late = None;
            let sent = beside(MSGSND, &args, |_| {
                late = Some(client.receive(id, SELECTION_EXACT, 4, 5_000).map_err(say)?);
                Ok(())
            })?;
            check!(sent == Ok(0), "msgsnd: {sent:?}");
            check!(late.is_some_and(|got| got.data == b"late"), "late");
            check!(
                code(client.receive(id, SELECTION_EXACT, 4, 20)) == ETIMEDOUT,
                "20 ms"
            );
            client.remove(OBJECT_KIND_QUEUE, id).map_err(say)?;
            check!(send(linux, 1, b"", 0) == Err(EINVAL), "it stays");
            Ok(())
        })
    })
}

pub fn semaphores() -> Result<(), String> {
    let op = |index, change, undo| wire::Operation {
        index,
        change,
        undo,
    };
    world(|| {
        with_client(|client| {
            let id = client
                .open_semaphores(0, 250, 0o600, OPEN_MODE_EXISTING)
                .map_err(say)?;
            let linux = id as u64;
            // All there can be, each with the longest numbers.
            client.set_semaphores(id, 0, &[32767; 250]).map_err(say)?;
            let all = client.read_semaphores(id).map_err(say)?;
            check!(all.semaphores.len() == 250, "{}", all.semaphores.len());
            check!(
                all.semaphores.iter().all(|one| one.value == 32767),
                "values"
            );
            check!(all.operated_at == 0, "a time of operating");

            client.set_semaphores(id, 1, &[4, 5]).map_err(say)?;
            let ops = [op(1, -4, false), op(1, 0, false), op(2, 1, false)];
            client.operate(id, &ops, 0).map_err(say)?;
            check!(semctl(linux, 1, GETVAL, 0) == Ok(0), "semaphore 1");
            check!(semctl(linux, 2, GETVAL, 0) == Ok(6), "semaphore 2");
            check!(
                code(client.operate(id, &[op(1, -1, false)], 0)) == EAGAIN,
                "now"
            );
            check!(
                code(client.operate(id, &[op(1, -1, false)], 20)) == ETIMEDOUT,
                "20 ms"
            );

            // A Linux program waits, and what is done here lets it go on.
            let bytes = op_bytes(&[(1, -3, 0)]);
            let args = [linux, bytes.as_ptr() as u64, 1];
            let got = beside(SEMOP, &args, |_| {
                let waits = || semctl(linux, 1, GETNCNT, 0) == Ok(1);
                give_way_until("the wait", waits)?;
                let all = client.read_semaphores(id).map_err(say)?;
                let one = &all.semaphores[1];
                check!((one.waiting_rise, one.waiting_zero) == (1, 0), "{one:?}");
                client.operate(id, &[op(1, 3, false)], 0).map_err(say)
            })?;
            check!(got == Ok(0), "semop: {got:?}");

            client.operate(id, &[op(1, 2, true)], 0).map_err(say)?;
            check!(sem::undo_entries() == 1, "undo is not noted");
            sem::process_gone(task::KERNEL_TASK);
            check!(semctl(linux, 1, GETVAL, 0) == Ok(0), "not undone");
            client.remove(OBJECT_KIND_SEMAPHORES, id).map_err(say)?;
            check!(code(client.read_semaphores(id)) == EINVAL, "it stays");
            Ok(())
        })
    })
}

pub fn refusals() -> Result<(), String> {
    const CREATE: u32 = OPEN_MODE_CREATE;
    world(|| {
        with_client(|client| {
            let segment = client.open_segment(1, 100, 0o600, CREATE).map_err(say)?;
            let queue = client.open_queue(1, 0o600, CREATE).map_err(say)?;
            let set = client.open_semaphores(1, 2, 0o600, CREATE).map_err(say)?;
            let op = |index, change| wire::Operation {
                index,
                change,
                undo: false,
            };
            let operate = |ops: &[wire::Operation], wait| code(client.operate(set, ops, wait));
            let (over, long) = (WAIT_MAX_MS + 1, TRANSFER_MAX + 1);
            let taken = OPEN_MODE_CREATE_NEW;
            let exact = SELECTION_EXACT;
            let huge = 1u64 << 63;
            let cases = [
                ("a mode", code(client.open_segment(0, 1, 0o1000, 0)), EINVAL),
                ("a way", code(client.open_segment(0, 1, 0, 3)), EINVAL),
                ("no size", code(client.open_segment(0, 0, 0, 0)), EINVAL),
                ("none", code(client.open_segment(2, 1, 0, 0)), ENOENT),
                ("taken", code(client.open_segment(1, 1, 0, taken)), EEXIST),
                ("bigger", code(client.open_segment(1, 101, 0, 0)), EINVAL),
                (
                    "long read",
                    code(client.read_segment(segment, 0, long as u32)),
                    EINVAL,
                ),
                (
                    "past it",
                    code(client.write_segment(segment, 99, b"ab")),
                    EINVAL,
                ),
                (
                    "far off",
                    code(client.write_segment(segment, u64::MAX, b"a")),
                    EINVAL,
                ),
                ("fits", code(client.write_segment(segment, 98, b"ab")), 0),
                ("type 0", code(client.send(queue, 0, b"", 0)), EINVAL),
                (
                    "a huge type",
                    code(client.send(queue, huge, b"", 0)),
                    EINVAL,
                ),
                (
                    "too long",
                    code(client.send(queue, 1, &[0; 8193], 0)),
                    EINVAL,
                ),
                ("a choice", code(client.receive(queue, 4, 1, 0)), EINVAL),
                (
                    "exactly 0",
                    code(client.receive(queue, exact, 0, 0)),
                    EINVAL,
                ),
                ("long wait", code(client.receive(queue, 0, 0, over)), EINVAL),
                (
                    "capacity",
                    code(client.set_queue_capacity(queue, 16_385)),
                    EPERM,
                ),
                ("no operation", operate(&[], 0), EINVAL),
                ("semaphore 2", operate(&[op(2, 1)], 0), EFBIG),
                ("semaphore 65536", operate(&[op(65_536, 1)], 0), EFBIG),
                ("a change", operate(&[op(0, 32_768)], 0), ERANGE),
                ("a long wait", operate(&[op(0, -1)], over), EINVAL),
                (
                    "101",
                    operate(&core::array::from_fn::<_, 101, _>(|_| op(0, 1)), 0),
                    E2BIG,
                ),
                (
                    "32768",
                    code(client.set_semaphores(set, 0, &[32_768])),
                    ERANGE,
                ),
                (
                    "65536",
                    code(client.set_semaphores(set, 0, &[65_536])),
                    ERANGE,
                ),
                (
                    "three",
                    code(client.set_semaphores(set, 0, &[0; 3])),
                    EINVAL,
                ),
                (
                    "from 4",
                    code(client.set_semaphores(set, u32::MAX, &[0])),
                    EINVAL,
                ),
                ("251", code(client.open_semaphores(0, 251, 0, 0)), EINVAL),
                ("a kind", code(client.list(3, 0)), EINVAL),
                (
                    "another id",
                    code(client.describe(OBJECT_KIND_QUEUE, queue + 1)),
                    EINVAL,
                ),
                ("no id", code(client.remove(OBJECT_KIND_QUEUE, -1)), EINVAL),
            ];
            for (what, got, want) in cases {
                check!(got == want, "{what} gave {got}, not {want}");
            }
            Ok(())
        })
    })
}

/// One handle, two users: each call has the rights of whoever makes it.
pub fn acts_as_its_caller() -> Result<(), String> {
    world(|| {
        with_client(|client| {
            become_user(USER);
            let new = OPEN_MODE_CREATE_NEW;
            let segment = client.open_segment(1, 10, 0o600, new).map_err(say)?;
            let queue = client.open_queue(1, 0o602, new).map_err(say)?;
            let set = client.open_semaphores(1, 1, 0o604, new).map_err(say)?;
            client.write_segment(segment, 0, b"secret").map_err(say)?;
            become_user(OTHER);
            let up = [wire::Operation {
                index: 0,
                change: 1,
                undo: false,
            }];
            let remove = |kind, id| code(client.remove(kind, id));
            let give = code(client.hand_over(OBJECT_KIND_QUEUE, queue, 1001, 1001, 0o666));
            let got = [
                ("read", code(client.read_segment(segment, 0, 6)), EACCES),
                (
                    "write",
                    code(client.write_segment(segment, 0, b"x")),
                    EACCES,
                ),
                (
                    "look",
                    code(client.describe(OBJECT_KIND_SEGMENT, segment)),
                    EACCES,
                ),
                ("send", code(client.send(queue, 1, b"x", 0)), 0),
                ("receive", code(client.receive(queue, 0, 0, 0)), EACCES),
                ("the values", code(client.read_semaphores(set)), 0),
                ("change them", code(client.operate(set, &up, 0)), EACCES),
                (
                    "set them",
                    code(client.set_semaphores(set, 0, &[1])),
                    EACCES,
                ),
                ("remove 1", remove(OBJECT_KIND_SEGMENT, segment), EPERM),
                ("remove 2", remove(OBJECT_KIND_QUEUE, queue), EPERM),
                ("remove 3", remove(OBJECT_KIND_SEMAPHORES, set), EPERM),
                ("give", give, EPERM),
                ("capacity", code(client.set_queue_capacity(queue, 1)), EPERM),
            ];
            become_user(Cred::ROOT);
            for (what, got, want) in got {
                check!(got == want, "{what} gave {got}, not {want}");
            }
            let bytes = client.read_segment(segment, 0, 6).map_err(say)?;
            check!(bytes == b"secret", "{bytes:?}");
            Ok(())
        })
    })
}

/// Every object there may be, whoever made it.
pub fn lists_in_pages() -> Result<(), String> {
    const ALL: usize = 256;
    world(|| {
        with_client(|client| {
            let mut made = Vec::new();
            for index in 0..ALL {
                let uid = u32::MAX - 9 - (index / USER_OBJECTS) as u32;
                become_user(Cred { uid, ..USER });
                let id = client.open_semaphores(-1 - index as i32, 1, 0o700, OPEN_MODE_CREATE_NEW);
                made.push(id.map_err(say)?);
            }
            become_user(OTHER);
            let (mut seen, mut from, mut pages) = (Vec::new(), 0, 0);
            loop {
                let page = client.list(OBJECT_KIND_SEMAPHORES, from).map_err(say)?;
                check!(page.objects.len() <= LIST_MAX, "{}", page.objects.len());
                seen.extend(page.objects.iter().map(|object| object.id));
                pages += 1;
                from = page.next;
                if from == 0 {
                    break;
                }
            }
            check!(seen == made && pages == ALL / LIST_MAX, "{pages} pages");
            let none = client.list(OBJECT_KIND_SEMAPHORES, 256).map_err(say)?;
            check!(none.objects.is_empty() && none.next == 0, "after all");
            let none = client.list(OBJECT_KIND_QUEUE, 0).map_err(say)?;
            check!(none.objects.is_empty() && none.next == 0, "of the others");
            Ok(())
        })
    })
}
