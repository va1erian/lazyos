//! System V objects go by one path, `/proc/sysvipc`, which the baseline leaves
//! out: a number does not say whose an object is, and the user's own are as
//! open to a sandbox of the user as their files would be.

use super::*;
use crate::tests::vfs_client::{code, published, Direct};
use messenger_generated::os_lazy_sysvipc_v1 as wire;
use wire::{OBJECT_KIND_QUEUE, OBJECT_KIND_SEGMENT, OBJECT_KIND_SEMAPHORES};

const REFUSED: u64 = EPERM.unsigned_abs();
const SHMGET: u64 = 29;
const SHMAT: u64 = 30;
const SHMCTL: u64 = 31;
const SEMOP: u64 = 65;
const SEMCTL: u64 = 66;
const MSGRCV: u64 = 70;
const MSGCTL: u64 = 71;

type Client = wire::Client<Direct>;

/// What the user has made: a segment, a queue and a set.
struct Ids {
    segment: i32,
    queue: i32,
    set: i32,
}

fn say(error: libmessenger::client::CallError) -> String {
    String::from(error.message())
}

fn make(client: &Client) -> Result<Ids, String> {
    let new = wire::OPEN_MODE_CREATE_NEW;
    let ids = Ids {
        segment: client.open_segment(1, 100, 0o666, new).map_err(say)?,
        queue: client.open_queue(1, 0o666, new).map_err(say)?,
        set: client.open_semaphores(1, 1, 0o666, new).map_err(say)?,
    };
    client
        .write_segment(ids.segment, 0, b"secret")
        .map_err(say)?;
    client.send(ids.queue, 1, b"secret", 0).map_err(say)?;
    Ok(ids)
}

pub fn objects() -> Result<(), String> {
    with_world(|| {
        published(|| {
            let client = Client::try_connect(Direct).map_err(|_| "connect")?;
            as_plain_user();
            let ids = make(&client)?;
            let outcome = under_rules(&client, &ids);
            as_plain_user();
            for (kind, id) in [
                (OBJECT_KIND_SEGMENT, ids.segment),
                (OBJECT_KIND_QUEUE, ids.queue),
                (OBJECT_KIND_SEMAPHORES, ids.set),
            ] {
                client.remove(kind, id).map_err(say)?;
            }
            outcome
        })
    })
}

fn under_rules(client: &Client, ids: &Ids) -> Result<(), String> {
    let up = [wire::Operation {
        index: 0,
        change: 1,
        undo: false,
    }];
    let looks = || {
        [
            ("find", code(client.open_segment(1, 0, 0, 0))),
            ("read", code(client.read_segment(ids.segment, 0, 6))),
            ("list", code(client.list(OBJECT_KIND_SEGMENT, 0))),
            (
                "describe",
                code(client.describe(OBJECT_KIND_QUEUE, ids.queue)),
            ),
            ("the values", code(client.read_semaphores(ids.set))),
        ]
    };
    let changes = || {
        [
            ("make", code(client.open_queue(0, 0o600, 1))),
            ("write", code(client.write_segment(ids.segment, 0, b"x"))),
            ("send", code(client.send(ids.queue, 1, b"x", 0))),
            ("operate", code(client.operate(ids.set, &up, 0))),
            ("set", code(client.set_semaphores(ids.set, 0, &[1]))),
            (
                "remove",
                code(client.remove(OBJECT_KIND_SEMAPHORES, ids.set)),
            ),
        ]
    };
    let refused = |calls: &[(&str, u64)], rules: &str| {
        for (what, got) in calls {
            check!(*got == REFUSED, "{rules}: {what} gave {got}");
        }
        Ok(())
    };
    let interface = [wire::INTERFACE_ID];
    confine_as_user(RULES, &interface)?;
    refused(&looks(), "no rule")?;
    refused(&changes(), "no rule")?;
    let receive = code(client.receive(ids.queue, 0, 0, 0));
    check!(receive == REFUSED, "no rule: receive gave {receive}");
    linux_refuses(ids)?;

    confine_as_user(&["read:/proc/sysvipc"], &interface)?;
    for (what, got) in looks() {
        check!(got == 0, "may read: {what} gave {got}");
    }
    refused(&changes(), "may read")?;

    confine_as_user(&["write:/proc/sysvipc"], &interface)?;
    let bytes = client.read_segment(ids.segment, 0, 6).map_err(say)?;
    check!(bytes == b"secret", "{bytes:?}");
    client.send(ids.queue, 1, b"x", 0).map_err(say)?;
    client.operate(ids.set, &up, 0).map_err(say)
}

/// The Linux calls are refused alike, and the listing is.
fn linux_refuses(ids: &Ids) -> Result<(), String> {
    let (segment, queue, set) = (ids.segment as u64, ids.queue as u64, ids.set as u64);
    let zero = [0u16; 3];
    let mut room = [0u64; 16];
    let room = room.as_mut_ptr() as u64;
    for (what, nr, args) in [
        ("shmget", SHMGET, [1, 0, 0, 0]),
        ("a new one", SHMGET, [0, 1, 0o600, 0]),
        ("shmat", SHMAT, [segment, 0, 0o10000, 0]),
        ("msgrcv", MSGRCV, [queue, room, 8, 0]),
        ("semop", SEMOP, [set, zero.as_ptr() as u64, 1, 0]),
        ("SHM_INFO", SHMCTL, [0, 14, room, 0]),
        ("MSG_INFO", MSGCTL, [0, 12, room, 0]),
        ("SEM_INFO", SEMCTL, [0, 0, 19, room]),
        ("IPC_INFO", SHMCTL, [0, 3, room, 0]),
    ] {
        let [a, b, c, d] = args;
        let got = process::linux::dispatch_args_for_test(nr, a, b, c, d) as i64;
        check!(got == EPERM, "{what} gave {got}");
    }
    check!(!opens("/proc/sysvipc/shm", O_RDONLY), "the listing opens");
    check!(
        opens("/proc/meminfo", O_RDONLY),
        "the rest of /proc does not"
    );
    Ok(())
}
