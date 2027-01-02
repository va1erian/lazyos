//! Calls that really wait, and what ends the wait.

use super::*;
use crate::ipc::mqueue::Until;
use crate::ipc::sysv::msg::{Message, Pick};
use crate::ipc::sysv::Error;

fn value(id: u64) -> Result<u64, u64> {
    semctl(id, 0, GETVAL, 0)
}

fn parked(slot: usize) -> bool {
    matches!(
        task::harness::state(slot),
        Some(task::TaskState::Blocked { .. })
    )
}

/// Have another task do `ops`, which waits; then run `body`.
fn waiter(
    id: u64,
    ops: &[(u16, i16, u16)],
    (count, body): (u64, impl FnOnce() -> Result<(), String>),
) -> Result<Result<u64, u64>, String> {
    let bytes = op_bytes(ops);
    let args = [id, bytes.as_ptr() as u64, ops.len() as u64];
    beside(SEMOP, &args, |_| {
        give_way_until("the wait", || semctl(id, 0, count, 0) == Ok(1))?;
        body()
    })
}

/// Who waits has it done the moment it can be, even if the value does not stay.
pub fn semaphore_rises() -> Result<(), String> {
    world(|| {
        let id = new_set(1)?;
        let got = waiter(
            id,
            &[(0, -2, 0)],
            (GETNCNT, || {
                check!(semop(id, &[(0, 1, 0)]) == Ok(0), "one");
                check!(value(id) == Ok(1) && !returned(), "one is not enough");
                check!(semop(id, &[(0, 1, 0)]) == Ok(0), "two");
                check!(value(id) == Ok(0), "nobody took them: {:?}", value(id));
                check!(semctl(id, 0, GETNCNT, 0) == Ok(0), "still counted");
                // No chance to run in between, and it has them all the same.
                check!(semop(id, &[(0, -1, SEM_NOWAIT)]) == Err(EAGAIN), "left");
                Ok(())
            }),
        )?;
        check!(got == Ok(0), "{got:?}");
        // SETVAL lets it go on too.
        let set = (GETNCNT, || {
            semctl(id, 0, SETVAL, 3).map(drop).map_err(errno)
        });
        let got = waiter(id, &[(0, -2, 0)], set)?;
        check!(got == Ok(0) && value(id) == Ok(1), "{got:?}");
        Ok(())
    })
}

/// What a call waits for is looked at, and the call only tried when that is
/// there: many that wait do not make the others slow.
pub fn left_alone() -> Result<(), String> {
    world(|| {
        let id = new_set(3)?;
        // It waits for 3, of which it brings one itself.
        let ops = [(2, 0, 0), (0, 1, 0), (0, -4, 0)];
        let got = waiter(
            id,
            &ops,
            (GETNCNT, || {
                let before = sem::attempts();
                for _ in 0..50 {
                    check!(semop(id, &[(1, 1, 0)]) == Ok(0), "another semaphore");
                }
                check!(semop(id, &[(0, 2, 0)]) == Ok(0), "two");
                let tried = sem::attempts() - before;
                check!(tried == 51, "{tried} attempts");
                check!(!returned(), "two are not enough");
                check!(semop(id, &[(0, 1, 0)]) == Ok(0), "the third");
                let tried = sem::attempts() - before;
                check!(tried == 53, "{tried} attempts, one of them its own");
                Ok(())
            }),
        )?;
        check!(got == Ok(0), "{got:?}");
        check!(semctl(id, 0, GETVAL, 0) == Ok(0), "left of it");
        Ok(())
    })
}

/// A value that is zero only between two calls is zero long enough.
pub fn semaphore_zero() -> Result<(), String> {
    world(|| {
        let id = new_set(1)?;
        check!(semop(id, &[(0, 2, 0)]) == Ok(0), "two");
        let got = waiter(
            id,
            &[(0, 0, 0)],
            (GETZCNT, || {
                check!(semctl(id, 0, GETNCNT, 0) == Ok(0), "the wrong count");
                check!(semop(id, &[(0, -2, 0)]) == Ok(0), "to zero");
                check!(semop(id, &[(0, 1, 0)]) == Ok(0), "and up again");
                Ok(())
            }),
        )?;
        check!(got == Ok(0), "{got:?}");
        // Zero, and then one of its own: the lock of old programs.
        let free = (GETZCNT, || {
            semop(id, &[(0, -1, 0)]).map(drop).map_err(errno)
        });
        let got = waiter(id, &[(0, 0, 0), (0, 1, 0)], free)?;
        check!(got == Ok(0) && value(id) == Ok(1), "{got:?}");
        Ok(())
    })
}

pub fn timeouts() -> Result<(), String> {
    world(|| {
        let id = new_set(1)?;
        let ops = op_bytes(&[(0, -1, 0)]);
        let wait = |time: [i64; 2]| {
            let time = time.as_ptr() as u64;
            sys(SEMTIMEDOP, &[id, ops.as_ptr() as u64, 1, time])
        };
        let start = crate::arch::time::monotonic_ns();
        check!(wait([0, 20_000_000]) == Err(EAGAIN), "20 ms");
        let took = crate::arch::time::monotonic_ns() - start;
        check!(took >= 20_000_000, "only {took} ns");
        check!(semctl(id, 0, GETNCNT, 0) == Ok(0), "it waits on");
        for bad in [[-1, 0], [0, -1], [0, 1_000_000_000]] {
            check!(wait(bad) == Err(EINVAL), "{bad:?}");
        }
        check!(wait([0, 0]) == Err(EAGAIN), "no time");
        check!(semop(id, &[(0, 1, 0)]) == Ok(0), "post");
        check!(wait([0, 0]) == Ok(0), "no time, and none needed");
        let wild = 0xFFFF_8000_0000_0000;
        let args = [id, ops.as_ptr() as u64, 1, wild];
        check!(sys_checked(SEMTIMEDOP, &args) == Err(EFAULT), "no memory");
        Ok(())
    })
}

/// A receiver of one type is not stopped by another, and a sender gets in
/// when there is room.
pub fn queue() -> Result<(), String> {
    world(|| {
        let id = new_queue()?;
        let mut room = [0i64; 2];
        let args = [id, room.as_mut_ptr() as u64, 8, 2, 0];
        let got = beside(MSGRCV, &args, |_| {
            check!(send(id, 1, b"not that", 0) == Ok(0), "send 1");
            give_way_until("time", {
                let end = crate::arch::time::monotonic_ns() + 2_000_000;
                move || crate::arch::time::monotonic_ns() > end
            })?;
            check!(!returned(), "the wrong type");
            check!(send(id, 2, b"this one", 0) == Ok(0), "send 2");
            Ok(())
        })?;
        check!(got == Ok(8) && room[0] == 2, "{got:?}, type {}", room[0]);
        check!(room[1].to_le_bytes() == *b"this one", "{room:?}");

        check!(send(id, 1, &[0; 8192], 0) == Ok(0), "fill");
        let mut message = Vec::from(7i64.to_le_bytes());
        message.resize(8 + 8192, 9);
        let args = [id, message.as_ptr() as u64, 8192, 0];
        let got = beside(MSGSND, &args, |_| {
            // Its first message of eight bytes is in the way.
            receive(id, 8, 0, 0).map(drop).map_err(errno)
        })?;
        check!(got == Ok(0), "send: {got:?}");
        receive(id, 8192, 0, 0).map_err(errno)?;
        let last = receive(id, 8192, 0, NOWAIT).map_err(errno)?;
        check!(last.0 == 7 && last.1.len() == 8192, "type {}", last.0);
        Ok(())
    })
}

/// A call that waits for an object that is removed says so.
pub fn removed() -> Result<(), String> {
    world(|| {
        let set = new_set(1)?;
        let gone = (GETNCNT, || semctl(set, 0, RMID, 0).map(drop).map_err(errno));
        let got = waiter(set, &[(0, -1, 0)], gone)?;
        check!(got == Err(EIDRM), "the set: {got:?}");
        let queue = new_queue()?;
        let mut room = [0i64; 2];
        let args = [queue, room.as_mut_ptr() as u64, 8, 0, 0];
        for early in [false, true] {
            // Before it waits there is just no such queue.
            let want = if early { EINVAL } else { EIDRM };
            let got = beside(MSGRCV, &args, |slot| {
                if !early {
                    give_way_until("the wait", || parked(slot))?;
                }
                let _ = sys(MSGCTL, &[queue, RMID, 0]);
                Ok(())
            })?;
            check!(got == Err(want), "the queue, early {early}: {got:?}");
        }
        Ok(())
    })
}

/// A signal ends the wait, and nothing of the call is left.
pub fn interrupted() -> Result<(), String> {
    use crate::task::signal::{self, Disposition, SigInfo, SIGUSR1};
    world(|| {
        let (set, queue) = (new_set(1)?, new_queue()?);
        let me = crate::tests::mqueue_suite::notify::process()?;
        let handler = Disposition::Handler {
            handler: 0x40_1000,
            flags: 0,
            restorer: 0x40_2000,
            mask: 0,
        };
        signal::set_action(me, SIGUSR1, handler).map_err(|error| format!("{error:?}"))?;
        signal::kill(me, me as i64, SIGUSR1, SigInfo::user(me, 0))
            .map_err(|error| format!("{error:?}"))?;
        signal::set_blocked(me, 0);
        let op = sem::Op {
            index: 0,
            change: -1,
            nowait: false,
            undo: true,
        };
        // The objects themselves: a system call that answers `EINTR` goes on
        // to the handler, for which this process has no user frame.
        let (set, queue) = (set as i32, queue as i32);
        let wait = Until::Forever;
        let operated = sem::operate(Id::ROOT, set, alloc::vec![op], wait);
        let whole = (8, false);
        let received = msg::receive(Id::ROOT, queue, Pick::Any, whole, Some(wait));
        // What can be done at once is done all the same.
        let message = Message {
            kind: 1,
            data: Vec::new(),
        };
        let sent = msg::send(Id::ROOT, queue, message, Some(wait));
        signal::set_blocked(me, u64::MAX);
        check!(operated == Err(Error::Interrupted), "semop: {operated:?}");
        check!(received == Err(Error::Interrupted), "msgrcv: {received:?}");
        check!(sent == Ok(()), "msgsnd: {sent:?}");
        let waiting = semctl(set as u64, 0, GETNCNT, 0);
        check!(waiting == Ok(0), "{waiting:?} wait on");
        check!(semop(set as u64, &[(0, 1, 0)]) == Ok(0), "post");
        check!(value(set as u64) == Ok(1), "its operation was done");
        Ok(())
    })
}

/// Who may not receive any more gets nothing of what comes.
pub fn right_taken_away() -> Result<(), String> {
    world(|| {
        let id = new_queue()?;
        let mut room = [0i64; 2];
        let args = [id, room.as_mut_ptr() as u64, 8, 0, 0];
        let got = beside(MSGRCV, &args, |slot| {
            credentials::set(slot, OTHER);
            give_way_until("the wait", || parked(slot))?;
            set_owner(MSGCTL, id, (0, 0), 0o600).map_err(errno)?;
            check!(send(id, 1, b"secret", 0) == Ok(0), "send");
            Ok(())
        })?;
        check!(got == Err(EACCES), "{got:?}");
        check!(receive(id, 8, 0, NOWAIT).is_ok(), "the message is gone");
        Ok(())
    })
}
