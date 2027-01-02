//! Shared memory: who finds a segment, who may use it, and what is said of it.

use super::*;

pub(super) const SHM_STAT: u64 = 13;
const SHM_INFO: u64 = 14;
const SHM_STAT_ANY: u64 = 15;

/// `shmget` with a size.
pub(super) fn get(key: u64, size: u64, flags: u64) -> Result<u64, u64> {
    sys(SHMGET, &[key, size, flags])
}

pub(super) fn attach(id: u64, address: u64, flags: u64) -> Result<u64, u64> {
    sys(SHMAT, &[id, address, flags])
}

pub(super) fn detach(address: u64) -> Result<u64, u64> {
    sys(SHMDT, &[address])
}

pub(super) fn remove(id: u64) -> Result<u64, u64> {
    sys(SHMCTL, &[id, RMID, 0])
}

/// How many address spaces have it.
pub(super) fn users(id: u64) -> Result<u64, u64> {
    fill(SHMCTL, id, STAT).map(|(_, bytes)| field64(&bytes, 88))
}

/// Two programs that know one number have the same memory.
pub fn two_processes() -> Result<(), String> {
    world(|| {
        let id = get(0x1234, 10_000, CREAT | EXCL | 0o600).map_err(errno)?;
        expect(&[
            ("the key", get(0x1234, 10_000, 0), Ok(id)),
            ("no size", get(0x1234, 0, 0o600), Ok(id)),
            ("again", get(0x1234, 10_000, CREAT), Ok(id)),
            ("anew", get(0x1234, 1, CREAT | EXCL), Err(EEXIST)),
            ("bigger", get(0x1234, 10_001, 0), Err(EINVAL)),
            ("another key", get(0x1235, 1, 0), Err(ENOENT)),
        ])?;
        let (one, two) = (Space::new()?, Space::new()?);
        one.enter();
        let here = attach(id, 0, 0).map_err(errno)?;
        two.enter();
        let there = attach(id, 0x5000_0000, 0).map_err(errno)?;
        check!(there == 0x5000_0000, "attached at {there:#x}");
        check!(users(id) == Ok(2), "{:?} users", users(id));

        check!(two.load(there + 9_000, 4)? == [0; 4], "not zero");
        one.store(here + 9_000, b"from one")?;
        two.store(there + 1, b"from two")?;
        check!(two.load(there + 9_000, 8)? == b"from one", "two misses it");
        check!(one.load(here + 1, 8)? == b"from two", "one misses it");

        let (_, stat) = fill(SHMCTL, id, STAT).map_err(errno)?;
        check!(field32(&stat, 0) == 0x1234, "key");
        check!(field32(&stat, 20) == 0o600, "mode");
        check!(field64(&stat, 48) == 10_000, "size");
        check!(field64(&stat, 56) > 0, "no time of attaching");
        check!(field64(&stat, 64) == 0, "a time of detaching");
        check!(stat[112..].iter().all(|byte| *byte == 0xEE), "too much");

        check!(detach(there) == Ok(0), "shmdt");
        check!(!two.can_touch(there, false), "still there");
        check!(detach(there) == Err(EINVAL), "twice");
        check!(users(id) == Ok(1), "{:?} users", users(id));
        // The bytes are the segment's, not of who attached it.
        let again = attach(id, 0, 0).map_err(errno)?;
        check!(two.load(again + 9_000, 8)? == b"from one", "lost");
        Ok(())
    })
}

pub fn refusals() -> Result<(), String> {
    const HUGE: u64 = 0o4000;
    world(|| {
        let id = get(0, 1, 0o600).map_err(errno)?;
        let wild = 0xFFFF_8000_0000_0000;
        expect(&[
            ("nothing", get(0, 0, 0o600), Err(EINVAL)),
            ("everything", get(0, u64::MAX, 0o600), Err(EINVAL)),
            ("huge pages", get(0, PAGE, HUGE | 0o600), Err(EINVAL)),
            ("an id of none", attach(id + 1, 0, 0), Err(EINVAL)),
            ("no id", attach(u64::MAX, 0, 0), Err(EINVAL)),
            ("nothing there", detach(0x5000_0000), Err(EINVAL)),
            ("a command", sys(SHMCTL, &[id, 77, 0]), Err(EINVAL)),
            ("another id", sys(SHMCTL, &[id + 1, STAT, 0]), Err(EINVAL)),
            ("a place", sys(SHMCTL, &[200, SHM_STAT, 0]), Err(EINVAL)),
            ("stat", sys_checked(SHMCTL, &[id, STAT, wild]), Err(EFAULT)),
            ("set", sys_checked(SHMCTL, &[id, SET, wild]), Err(EFAULT)),
            ("info", sys_checked(SHMCTL, &[0, INFO, wild]), Err(EFAULT)),
            (
                "no owner",
                set_owner(SHMCTL, id, (u32::MAX, 0), 0),
                Err(EINVAL),
            ),
        ])?;
        check!(remove(id) == Ok(0), "remove");
        check!(remove(id) == Err(EINVAL), "twice");
        // Another one in the same place is not the old one.
        let next = get(0, 1, 0o600).map_err(errno)?;
        check!(next != id && next & 0xFF == id & 0xFF, "{id} then {next}");
        check!(users(id) == Err(EINVAL), "the old id");
        Ok(())
    })
}

/// The mode says who may read and who may write; root may.
pub fn permissions() -> Result<(), String> {
    const RDONLY: u64 = 0o10000;
    const EXEC: u64 = 0o100000;
    world(|| {
        let space = Space::new()?;
        space.enter();
        become_user(USER);
        let id = get(7, PAGE, CREAT | 0o640).map_err(errno)?;
        check!(attach(id, 0, 0).is_ok(), "the owner");
        check!(attach(id, 0, EXEC) == Err(EACCES), "executable");
        become_user(Cred {
            gid: USER.gid,
            ..OTHER
        });
        check!(attach(id, 0, RDONLY).is_ok(), "the group reads");
        check!(attach(id, 0, 0) == Err(EACCES), "the group writes");
        check!(get(7, 0, 0o400) == Ok(id), "asks to read");
        check!(get(7, 0, 0o600) == Err(EACCES), "asks to write");
        become_user(OTHER);
        expect(&[
            ("others read", attach(id, 0, RDONLY), Err(EACCES)),
            ("others look", users(id), Err(EACCES)),
            ("others find it", get(7, 0, 0), Ok(id)),
            ("others take it", get(7, 0, 0o400), Err(EACCES)),
            ("others remove", remove(id), Err(EPERM)),
        ])?;
        become_user(Cred::ROOT);
        check!(attach(id, 0, 0).is_ok(), "root");
        Ok(())
    })
}

/// A segment is given away by its owner, and its creator keeps it too.
pub fn ownership() -> Result<(), String> {
    world(|| {
        become_user(USER);
        let id = get(7, PAGE, CREAT | 0o600).map_err(errno)?;
        check!(set_owner(SHMCTL, id, (1001, 1001), 0o7600) == Ok(0), "give");
        become_user(OTHER);
        let (_, stat) = fill(SHMCTL, id, STAT).map_err(errno)?;
        let fields = [4, 8, 12, 16, 20].map(|at| field32(&stat, at));
        check!(fields == [1001, 1001, 1000, 1000, 0o600], "{fields:?}");
        check!(set_owner(SHMCTL, id, (1001, 1001), 0) == Ok(0), "the owner");
        become_user(USER);
        // A creator without the right to read may still manage it.
        check!(users(id) == Err(EACCES), "the mode");
        check!(remove(id) == Ok(0), "the creator");
        Ok(())
    })
}

/// A user has a share of the objects, of each kind, and others have theirs.
pub fn limits() -> Result<(), String> {
    use crate::ipc::sysv::{OBJECTS_MAX, USER_OBJECTS};
    let new: [(&str, u64, [u64; 3]); 3] = [
        ("segment", SHMGET, [0, 1, 0o600]),
        ("queue", MSGGET, [0, 0o600, 0]),
        ("set", SEMGET, [0, 1, 0o600]),
    ];
    world(|| {
        for (what, nr, args) in new {
            for index in 0..OBJECTS_MAX {
                let uid = 2000 + (index / USER_OBJECTS) as u32;
                become_user(Cred { uid, ..USER });
                let got = sys(nr, &args);
                check!(got.is_ok(), "{what} {index}: {got:?}");
                if index % USER_OBJECTS == USER_OBJECTS - 1 {
                    check!(sys(nr, &args) == Err(ENOSPC), "{what} {index}: more");
                }
            }
            become_user(OTHER);
            check!(sys(nr, &args) == Err(ENOSPC), "{what}: no place left");
            become_user(Cred::ROOT);
            clear();
            check!(sys(nr, &args).is_ok(), "{what}: none after all");
        }
        Ok(())
    })
}

/// What `ipcs` reads: the commands that go by place, and `/proc`.
pub fn listing() -> Result<(), String> {
    world(|| {
        become_user(USER);
        let ids = [
            get(1, 1, CREAT | 0o600).map_err(errno)?,
            get(2, PAGE + 1, CREAT | 0o600).map_err(errno)?,
        ];
        let queue = sys(MSGGET, &[3, CREAT | 0o604]).map_err(errno)?;
        let set = sys(SEMGET, &[4, 5, CREAT | 0o604]).map_err(errno)?;
        check!(remove(ids[0]) == Ok(0), "remove");
        become_user(OTHER);
        let (highest, info) = fill(SHMCTL, 0, SHM_INFO).map_err(errno)?;
        check!(highest == 1, "the highest place is {highest}");
        check!(field32(&info, 0) == 1, "{} segments", field32(&info, 0));
        check!(field64(&info, 8) == 2, "{} pages", field64(&info, 8));
        check!(fill(SHMCTL, 0, SHM_STAT) == Err(EINVAL), "an empty place");
        check!(fill(SHMCTL, 1, SHM_STAT) == Err(EACCES), "the mode");
        let (id, any) = fill(SHMCTL, 1, SHM_STAT_ANY).map_err(errno)?;
        check!(id == ids[1] && field64(&any, 48) == PAGE + 1, "any: {id}");
        let by_id = fill(SHMCTL, ids[1], SHM_STAT_ANY).map_err(errno)?.0;
        check!(by_id == ids[1], "an id is a place too: {by_id}");
        for (path, id, words) in [
            ("/proc/sysvipc/shm", ids[1], ["2", "600", "4097"]),
            ("/proc/sysvipc/msg", queue, ["3", "604", "0"]),
            ("/proc/sysvipc/sem", set, ["4", "604", "5"]),
        ] {
            let text = read_file(path)?;
            let id = format!("{id}");
            let line = text.lines().nth(1).unwrap_or_default();
            let mut fields = line.split_whitespace();
            let start = [fields.next(), fields.next(), fields.next(), fields.next()];
            let want = [words[0], &id, words[1], words[2]].map(Some);
            check!(start == want, "{path}: {line}");
            check!(text.lines().count() == 2, "{path}: {text}");
        }
        let most = read_file("/proc/sys/kernel/shmmni")?;
        check!(most == "64\n", "shmmni is {most}");
        let sizes = read_file("/proc/sys/kernel/sem")?;
        check!(sizes == "250\t16000\t100\t64\n", "sem is {sizes}");
        Ok(())
    })
}

fn read_file(path: &str) -> Result<String, String> {
    let mut name = Vec::from(path.as_bytes());
    name.push(0);
    let fd = sys(2, &[name.as_ptr() as u64, 0, 0]).map_err(errno)?;
    let mut bytes = alloc::vec![0u8; PAGE as usize];
    let got = sys(0, &[fd, bytes.as_mut_ptr() as u64, PAGE]);
    sys(3, &[fd]).map_err(errno)?;
    bytes.truncate(got.map_err(errno)? as usize);
    String::from_utf8(bytes).map_err(|_| String::from("not text"))
}
