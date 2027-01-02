//! Sets of semaphores: the values, and operations that are done all or none.

use super::*;

const GETPID: u64 = 11;
const GETALL: u64 = 13;
const SETALL: u64 = 17;

fn all(id: u64, count: usize) -> Result<Vec<u16>, u64> {
    let mut values = alloc::vec![0u16; count + 1];
    semctl(id, 0, GETALL, values.as_mut_ptr() as u64)?;
    // Not one more than there are.
    if values.pop() != Some(0) {
        return Err(EFAULT);
    }
    Ok(values)
}

fn set_all(id: u64, values: &[u16]) -> Result<u64, u64> {
    semctl(id, 0, SETALL, values.as_ptr() as u64)
}

pub fn values() -> Result<(), String> {
    world(|| {
        let id = sys(SEMGET, &[5, 3, CREAT | 0o600]).map_err(errno)?;
        check!(all(id, 3) == Ok(alloc::vec![0; 3]), "a new one");
        check!(set_all(id, &[1, 32767, 3]) == Ok(0), "SETALL");
        check!(semctl(id, 2, SETVAL, 30) == Ok(0), "SETVAL");
        check!(
            all(id, 3) == Ok(alloc::vec![1, 32767, 30]),
            "{:?}",
            all(id, 3)
        );
        check!(semctl(id, 1, GETVAL, 0) == Ok(32767), "GETVAL");
        let (_, before) = fill(SEMCTL, id, STAT).map_err(errno)?;
        check!(field64(&before, 48) == 0, "a time of operating");
        check!(semop(id, &[(0, 4, 0), (2, -10, 0)]) == Ok(0), "semop");
        check!(
            all(id, 3) == Ok(alloc::vec![5, 32767, 20]),
            "{:?}",
            all(id, 3)
        );
        let (_, stat) = fill(SEMCTL, id, STAT).map_err(errno)?;
        check!(field64(&stat, 48) > 0, "no time of operating");
        check!(field64(&stat, 80) == 3, "{} of them", field64(&stat, 80));
        check!(stat[104..].iter().all(|byte| *byte == 0xEE), "too much");
        // Who changed one last, which the kernel task's 0 does not tell apart.
        let ops = op_bytes(&[(1, -7, 0)]);
        let mut slot = 0;
        let got = beside(SEMOP, &[id, ops.as_ptr() as u64, 1], |other| {
            slot = other as u64;
            Ok(())
        })?;
        check!(got == Ok(0), "the other: {got:?}");
        check!(semctl(id, 1, GETPID, 0) == Ok(slot), "GETPID");
        check!(semctl(id, 0, GETPID, 0) == Ok(0), "another semaphore");
        Ok(())
    })
}

/// One that cannot be done keeps the others from being done.
pub fn all_or_none() -> Result<(), String> {
    world(|| {
        let id = new_set(3)?;
        check!(set_all(id, &[2, 0, 32767]) == Ok(0), "SETALL");
        let wait = SEM_NOWAIT;
        let undo = SEM_UNDO | SEM_NOWAIT;
        let refused: [(&str, &[(u16, i16, u16)], u64); 6] = [
            ("too few", &[(0, -1, wait), (1, -1, wait)], EAGAIN),
            ("not zero", &[(1, 1, wait), (1, 0, wait)], EAGAIN),
            ("too many", &[(0, -2, wait), (2, 1, wait)], ERANGE),
            (
                "with undo",
                &[(0, -2, undo), (1, 5, undo), (1, -6, undo)],
                EAGAIN,
            ),
            ("no such", &[(0, -1, wait), (3, 1, wait)], EFBIG),
            ("twice", &[(0, -2, wait), (0, -1, wait)], EAGAIN),
        ];
        for (what, ops, want) in refused {
            check!(semop(id, ops) == Err(want), "{what}: {:?}", semop(id, ops));
            let now = all(id, 3);
            check!(now == Ok(alloc::vec![2, 0, 32767]), "{what} left {now:?}");
        }
        check!(sem::undo_entries() == 0, "something to undo is left");
        // In order: the later ones count on the earlier.
        check!(
            semop(id, &[(1, 3, 0), (1, -3, 0), (1, 0, 0)]) == Ok(0),
            "order"
        );
        check!(all(id, 3) == Ok(alloc::vec![2, 0, 32767]), "after all");
        Ok(())
    })
}

pub fn refusals() -> Result<(), String> {
    world(|| {
        let id = sys(SEMGET, &[5, 2, CREAT | 0o600]).map_err(errno)?;
        let wild = 0xFFFF_8000_0000_0000;
        let ops = op_bytes(&[(0, 1, 0)]);
        let ops = ops.as_ptr() as u64;
        let many = [(0, 1, 0); 101];
        let new = |key, count, flags| sys(SEMGET, &[key, count, flags]);
        let less = u64::MAX;
        expect(&[
            ("none", new(0, 0, 0o600), Err(EINVAL)),
            ("too many", new(0, 251, 0o600), Err(EINVAL)),
            ("fewer than none", new(0, less, 0o600), Err(EINVAL)),
            ("any number", new(5, 0, 0), Ok(id)),
            ("more than it has", new(5, 3, 0), Err(EINVAL)),
            ("anew", new(5, 2, CREAT | EXCL), Err(EEXIST)),
            ("no key", new(6, 2, 0), Err(ENOENT)),
            ("no operation", semop(id, &[]), Err(EINVAL)),
            ("101", semop(id, &many), Err(E2BIG)),
            ("100", semop(id, &many[..100]), Ok(0)),
            ("no id", sys(SEMOP, &[less, ops, 1]), Err(EINVAL)),
            ("another id", sys(SEMOP, &[id + 1, ops, 1]), Err(EINVAL)),
            ("no memory", sys_checked(SEMOP, &[id, wild, 1]), Err(EFAULT)),
            ("semaphore 2", semctl(id, 2, GETVAL, 0), Err(EINVAL)),
            ("semaphore -1", semctl(id, less, SETVAL, 1), Err(EINVAL)),
            ("semaphore 2 set", semctl(id, 2, SETVAL, 1), Err(EINVAL)),
            ("below zero", semctl(id, 0, SETVAL, less), Err(ERANGE)),
            ("32768", semctl(id, 0, SETVAL, 32768), Err(ERANGE)),
            ("32768 in all", set_all(id, &[0, 32768]), Err(ERANGE)),
            ("a command", semctl(id, 0, 77, 0), Err(EINVAL)),
            (
                "all",
                sys_checked(SEMCTL, &[id, 0, GETALL, wild]),
                Err(EFAULT),
            ),
            (
                "set all",
                sys_checked(SEMCTL, &[id, 0, SETALL, wild]),
                Err(EFAULT),
            ),
            (
                "stat",
                sys_checked(SEMCTL, &[id, 0, STAT, wild]),
                Err(EFAULT),
            ),
            ("still", semctl(id, 0, GETVAL, 0), Ok(100)),
            ("remove", semctl(id, 0, RMID, 0), Ok(0)),
            ("removed", semop(id, &[(0, 1, 0)]), Err(EINVAL)),
        ])
    })
}

pub fn permissions() -> Result<(), String> {
    world(|| {
        become_user(USER);
        let id = sys(SEMGET, &[1, 1, CREAT | 0o604]).map_err(errno)?;
        become_user(OTHER);
        expect(&[
            ("a look", semctl(id, 0, GETVAL, 0), Ok(0)),
            ("zero is a look", semop(id, &[(0, 0, 0)]), Ok(0)),
            ("a change", semop(id, &[(0, 1, 0)]), Err(EACCES)),
            ("no such one", semop(id, &[(9, 1, 0)]), Err(EFBIG)),
            ("a value", semctl(id, 0, SETVAL, 1), Err(EACCES)),
            ("remove", semctl(id, 0, RMID, 0), Err(EPERM)),
            (
                "give",
                set_owner(SEMCTL, id, (1001, 1001), 0o666),
                Err(EPERM),
            ),
        ])?;
        become_user(USER);
        check!(set_owner(SEMCTL, id, (1000, 1000), 0) == Ok(0), "close it");
        check!(semop(id, &[(0, 1, 0)]) == Err(EACCES), "its own owner");
        become_user(Cred::ROOT);
        check!(semop(id, &[(0, 1, 0)]) == Ok(0), "root");
        Ok(())
    })
}
