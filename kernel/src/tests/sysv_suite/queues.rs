//! Message queues: which message a receiver gets, and how full a queue may be.

use super::*;

const NOERROR: u64 = 0o10000;
const EXCEPT: u64 = 0o20000;
const COPY: u64 = 0o40000;

fn remove(id: u64) -> Result<u64, u64> {
    sys(MSGCTL, &[id, RMID, 0])
}

/// The messages in a queue, by `IPC_STAT`: how many, and their bytes.
fn held(id: u64) -> Result<(u64, u64), u64> {
    fill(MSGCTL, id, STAT).map(|(_, bytes)| (field64(&bytes, 80), field64(&bytes, 72)))
}

/// Each way to choose, always the oldest that will do.
pub fn types() -> Result<(), String> {
    world(|| {
        let id = new_queue()?;
        let all: [(i64, &[u8]); 7] = [
            (5, b"a"),
            (3, b"b"),
            (9, b"c"),
            (3, b"d"),
            (5, b"e"),
            (4, b""),
            (i64::MAX, b"g"),
        ];
        for (kind, data) in all {
            check!(send(id, kind, data, 0) == Ok(0), "send {kind}");
        }
        check!(held(id) == Ok((7, 6)), "holds {:?}", held(id));
        let wanted: [(&str, i64, u64, Result<(i64, &[u8]), u64>); 11] = [
            ("the type", 3, 0, Ok((3, b"b"))),
            ("none of it", 8, NOWAIT, Err(ENOMSG)),
            ("none so low", -2, NOWAIT, Err(ENOMSG)),
            ("the lowest", -5, 0, Ok((3, b"d"))),
            ("the next lowest", -5, 0, Ok((4, b""))),
            ("any but", 5, EXCEPT, Ok((9, b"c"))),
            ("the first", 0, 0, Ok((5, b"a"))),
            ("the next", 0, EXCEPT, Ok((5, b"e"))),
            ("any but the last", i64::MAX, EXCEPT | NOWAIT, Err(ENOMSG)),
            ("up to the end", i64::MIN, 0, Ok((i64::MAX, b"g"))),
            ("an empty queue", 0, NOWAIT, Err(ENOMSG)),
        ];
        for (what, kind, flags, want) in wanted {
            let got = receive(id, 8, kind, flags);
            let got = got.as_ref().map(|(kind, data)| (*kind, &data[..]));
            check!(got == want.as_ref().map(|want| *want), "{what}: {got:?}");
        }
        check!(held(id) == Ok((0, 0)), "left {:?}", held(id));
        Ok(())
    })
}

/// A message that is too long for the receiver stays, or is cut.
pub fn sizes() -> Result<(), String> {
    world(|| {
        let id = new_queue()?;
        let long = alloc::vec![0xA5; 8192];
        check!(send(id, 1, &long, 0) == Ok(0), "the longest");
        check!(send(id, 1, &[0; 8193], 0) == Err(EINVAL), "longer");
        check!(receive(id, 8191, 0, 0).map(drop) == Err(E2BIG), "no room");
        check!(held(id) == Ok((1, 8192)), "it is gone");
        check!(receive(id, 9000, 0, 0) == Ok((1, long.clone())), "whole");
        check!(send(id, 2, &long, 0) == Ok(0), "again");
        let cut = receive(id, 3, 0, NOERROR);
        check!(cut == Ok((2, alloc::vec![0xA5; 3])), "cut: {cut:?}");
        check!(held(id) == Ok((0, 0)), "the rest is not lost");
        Ok(())
    })
}

/// A queue is full of bytes or of messages, and its owner may say so sooner.
pub fn capacity() -> Result<(), String> {
    world(|| {
        become_user(USER);
        let id = new_queue()?;
        let half = alloc::vec![1; 8192];
        for _ in 0..2 {
            check!(send(id, 1, &half, NOWAIT) == Ok(0), "it does not fit");
        }
        check!(send(id, 1, b"x", NOWAIT) == Err(EAGAIN), "over the bytes");
        check!(send(id, 1, b"", NOWAIT) == Ok(0), "no bytes at all");
        for _ in 0..3 {
            receive(id, 8192, 0, 0).map_err(errno)?;
        }
        let set = |bytes: u64| {
            let (_, mut stat) = fill(MSGCTL, id, STAT)?;
            stat[88..96].copy_from_slice(&bytes.to_le_bytes());
            sys(MSGCTL, &[id, SET, stat.as_ptr() as u64])
        };
        check!(set(16_385) == Err(EPERM), "more than all");
        check!(set(4) == Ok(0), "set");
        check!(send(id, 1, b"12345", NOWAIT) == Err(EAGAIN), "over four");
        check!(send(id, 1, b"1234", NOWAIT) == Ok(0), "four");
        check!(set(16_384) == Ok(0), "back");
        let mut more = 0;
        while send(id, 1, b"", NOWAIT) == Ok(0) {
            more += 1;
        }
        check!(more == 1023, "{more} empty messages");
        Ok(())
    })
}

pub fn refusals() -> Result<(), String> {
    world(|| {
        let id = sys(MSGGET, &[5, CREAT | 0o600]).map_err(errno)?;
        let wild = 0xFFFF_8000_0000_0000;
        let message = [1i64, 2];
        let from = message.as_ptr() as u64;
        let less = u64::MAX;
        let call = |nr, args: &[u64]| sys(nr, args);
        expect(&[
            ("the key", call(MSGGET, &[5, 0]), Ok(id)),
            ("anew", call(MSGGET, &[5, CREAT | EXCL]), Err(EEXIST)),
            ("no key", call(MSGGET, &[6, 0]), Err(ENOENT)),
            ("type 0", send(id, 0, b"x", 0), Err(EINVAL)),
            ("type -1", send(id, -1, b"x", 0), Err(EINVAL)),
            ("no id", call(MSGSND, &[less, from, 8, 0]), Err(EINVAL)),
            ("other id", call(MSGSND, &[id + 1, from, 8, 0]), Err(EINVAL)),
            ("a length", call(MSGSND, &[id, from, less, 0]), Err(EINVAL)),
            (
                "no message",
                sys_checked(MSGSND, &[id, wild, 8, 0]),
                Err(EFAULT),
            ),
            (
                "no room",
                call(MSGRCV, &[id, from, less, 0, 0]),
                Err(EINVAL),
            ),
            ("a look", call(MSGRCV, &[id, from, 8, 0, COPY]), Err(ENOSYS)),
            ("a command", call(MSGCTL, &[id, 77, 0]), Err(EINVAL)),
            ("stat", sys_checked(MSGCTL, &[id, STAT, wild]), Err(EFAULT)),
            ("set", sys_checked(MSGCTL, &[id, SET, wild]), Err(EFAULT)),
            ("remove", remove(id), Ok(0)),
            ("removed", send(id, 1, b"x", 0), Err(EINVAL)),
        ])
    })
}

pub fn permissions() -> Result<(), String> {
    world(|| {
        become_user(USER);
        let inbox = sys(MSGGET, &[1, CREAT | 0o602]).map_err(errno)?;
        let board = sys(MSGGET, &[2, CREAT | 0o604]).map_err(errno)?;
        check!(send(board, 1, b"news", 0) == Ok(0), "the owner");
        become_user(OTHER);
        check!(send(inbox, 1, b"hello", 0) == Ok(0), "into the inbox");
        check!(receive(board, 8, 0, 0).is_ok(), "from the board");
        expect(&[
            ("the inbox", receive(inbox, 8, 0, 0).map(|_| 0), Err(EACCES)),
            ("the board", send(board, 1, b"x", 0), Err(EACCES)),
            ("a look", held(inbox).map(|_| 0), Err(EACCES)),
            ("remove", remove(inbox), Err(EPERM)),
            (
                "give",
                set_owner(MSGCTL, board, (1001, 1001), 0o666),
                Err(EPERM),
            ),
        ])?;
        become_user(Cred::ROOT);
        check!(
            receive(inbox, 8, 0, 0) == Ok((1, b"hello".to_vec())),
            "root"
        );
        Ok(())
    })
}
