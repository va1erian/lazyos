//! `mq_notify`. The process told is a forked child of the kernel task with
//! every signal blocked, so its signal stays pending and can be read back.

use super::*;
use crate::task::signal::{self, bit, SIGUSR1, SIGUSR2, SI_MESGQ};

const SIGEV_SIGNAL: u64 = 0;
const SIGEV_NONE: u64 = 1;
const SIGEV_THREAD: u64 = 2;

/// A process of its own, and the current task.
pub(in crate::tests) fn process() -> Result<usize, String> {
    task::harness::switch_current(task::KERNEL_TASK);
    let slot = task::spawn_fork().map_err(|error| format!("spawn: {error}"))?;
    task::harness::set_kind(slot, task::Kind::Linux);
    task::harness::set_kernel_frame(slot).ok_or("the child has no frame")?;
    signal::set_blocked(slot, u64::MAX);
    task::harness::switch_current(slot);
    Ok(slot)
}

/// `mq_notify` with a `struct sigevent`.
pub(super) fn notify(fd: u64, signo: u32, how: u64, value: u64) -> Result<u64, u64> {
    let event = [value, u64::from(signo) | how << 32, 0, 0, 0, 0, 0, 0];
    sys(MQ_NOTIFY, &[fd, event.as_ptr() as u64])
}

fn ask(fd: u64) -> Result<u64, u64> {
    notify(fd, u32::from(SIGUSR1), SIGEV_SIGNAL, 0xfeed)
}

/// Whether `slot` was told since the last time.
fn told(slot: usize) -> bool {
    let told = signal::pending(slot) & bit(SIGUSR1) != 0;
    signal::harness::clear_pending(slot);
    told
}

/// One signal, for a message that comes to the empty queue, with who sent it.
pub fn signals_once() -> Result<(), String> {
    world(|| {
        let waiter = process()?;
        let fd = make("q", 4, 8)?;
        check!(send(fd, b"before", 0) == Ok(0), "send");
        check!(ask(fd) == Ok(0), "mq_notify");
        let sender = process()?;
        let other = open("q", O_RDWR, 0, None).map_err(errno)?;
        check!(send(other, b"more", 0) == Ok(0), "send");
        check!(!told(waiter), "the queue was not empty");
        check!(receive(other, 8).is_ok(), "receive");
        check!(receive(other, 8).is_ok(), "receive");
        check!(!told(waiter), "told of a receive");
        check!(send(other, b"news", 0) == Ok(0), "send");
        let info = signal::harness::recorded_process_info(waiter, SIGUSR1);
        check!(told(waiter), "not told");
        let info = info.ok_or("no siginfo")?;
        check!(
            (info.code, info.pid, info.uid, info.addr) == (SI_MESGQ, sender, 0, 0xfeed),
            "{info:?}"
        );
        check!(receive(other, 8).is_ok(), "receive");
        check!(send(other, b"again", 0) == Ok(0), "send");
        check!(!told(waiter) && !told(sender), "told twice");
        Ok(())
    })
}

/// One process at a time, until it takes it back, is told or is gone.
pub fn registration() -> Result<(), String> {
    world(|| {
        let first = process()?;
        let fd = make("q", 4, 8)?;
        check!(ask(fd) == Ok(0), "the first");
        check!(ask(fd) == Err(EBUSY), "the same again");
        let second = process()?;
        let other = open("q", O_RDWR, 0, None).map_err(errno)?;
        check!(ask(other) == Err(EBUSY), "the second");
        // Taking back what is another's does nothing.
        check!(sys(MQ_NOTIFY, &[other, 0]) == Ok(0), "null");
        check!(ask(other) == Err(EBUSY), "the second took it");
        task::harness::switch_current(first);
        check!(sys(MQ_NOTIFY, &[fd, 0]) == Ok(0), "null of the first");
        task::harness::switch_current(second);
        check!(ask(other) == Ok(0), "after the first took it back");
        task::harness::switch_current(task::KERNEL_TASK);
        task::harness::finish(second, 0);
        task::harness::switch_current(first);
        check!(ask(fd) == Ok(0), "after the second died");
        // `SIGEV_NONE` takes the place as well, and is used up in silence.
        check!(sys(MQ_NOTIFY, &[fd, 0]) == Ok(0), "null");
        check!(notify(fd, 0, SIGEV_NONE, 0) == Ok(0), "SIGEV_NONE");
        check!(ask(fd) == Err(EBUSY), "beside SIGEV_NONE");
        check!(send(fd, b"a", 0) == Ok(0), "send");
        check!(!told(first), "SIGEV_NONE told");
        check!(ask(fd) == Ok(0), "after SIGEV_NONE");
        Ok(())
    })
}

/// Closing a descriptor of the queue, or putting another in its place, ends
/// it; another process's close does not.
pub fn ends_with_close() -> Result<(), String> {
    const DUP2: u64 = 33;
    world(|| {
        let waiter = process()?;
        let fd = make("q", 4, 8)?;
        let keep = open("q", O_RDWR, 0, None).map_err(errno)?;
        check!(ask(fd) == Ok(0), "mq_notify");
        let other = process()?;
        let theirs = open("q", O_RDWR, 0, None).map_err(errno)?;
        check!(close(theirs) == Ok(0), "close");
        check!(ask(keep) != Ok(0), "another's close ended it");
        task::harness::switch_current(waiter);
        check!(close(fd) == Ok(0), "close");
        check!(ask(keep) == Ok(0), "the close did not end it");
        let copy = sys(32, &[keep]).map_err(errno)?;
        check!(sys(DUP2, &[0, copy]) == Ok(copy), "dup2");
        check!(ask(keep) == Ok(0), "the dup2 did not end it");
        check!(send(keep, b"a", 0) == Ok(0), "send");
        check!(told(waiter) && !told(other), "the wrong one told");
        Ok(())
    })
}

pub fn validation() -> Result<(), String> {
    world(|| {
        process()?;
        let fd = make("q", 4, 8)?;
        let cases = [
            ("signal 65", notify(fd, 65, SIGEV_SIGNAL, 0), EINVAL),
            ("signal -1", notify(fd, u32::MAX, SIGEV_SIGNAL, 0), EINVAL),
            ("SIGEV_THREAD", notify(fd, 0, SIGEV_THREAD, 0), EINVAL),
            ("a bad kind", notify(fd, 10, 99, 0), EINVAL),
            ("a bad fd", notify(99, 10, SIGEV_SIGNAL, 0), EBADF),
            ("a terminal", sys(MQ_NOTIFY, &[0, 0]), EBADF),
        ];
        for (what, got, want) in cases {
            check!(got == Err(want), "{what}: {got:?}, not {want}");
        }
        check!(
            notify(fd, u32::from(SIGUSR2), SIGEV_SIGNAL, 0) == Ok(0),
            "a refused one took the place"
        );
        Ok(())
    })
}

/// A message that a parked receiver gets is not news.
pub fn waiting_receiver() -> Result<(), String> {
    use super::waiting::{give_way_until, with_receiver, COUNT, NAME};
    use core::sync::atomic::Ordering;
    world(|| {
        let fd = make(NAME, 4, 8)?;
        with_receiver(fd, || {
            parked()?;
            check!(
                notify(fd, 0, SIGEV_NONE, 0) == Ok(0),
                "registering a kernel task"
            );
            send(fd, b"m", 1).map_err(errno)?;
            give_way_until("a receive", || COUNT.load(Ordering::Acquire) == 1)?;
            check!(ask(fd) == Err(EBUSY), "the registration was used up");
            check!(sys(MQ_NOTIFY, &[fd, 0]) == Ok(0), "null");
            Ok(())
        })
    })
}

/// A receiver whose wait a signal ends just before a message comes takes it
/// along: the sender has told nobody else.
pub fn interrupted_receiver() -> Result<(), String> {
    use super::waiting::{give_way_until, with_receiver_at, COUNT, NAME};
    use core::sync::atomic::Ordering;
    world(|| {
        let fd = make(NAME, 4, 8)?;
        with_receiver_at(fd, |slot| {
            for round in 1..=100 {
                parked()?;
                task::harness::interrupt(slot);
                send(fd, b"m", 1).map_err(errno)?;
                give_way_until("a receive", || COUNT.load(Ordering::Acquire) == round)?;
            }
            Ok(())
        })
    })
}

/// A receiver on its way whose message another one took has the next, which is
/// not news either.
pub fn overtaken_receiver() -> Result<(), String> {
    use super::waiting::{give_way_until, with_receiver, COUNT, NAME};
    use core::sync::atomic::Ordering;
    world(|| {
        let fd = make(NAME, 4, 8)?;
        with_receiver(fd, || {
            parked()?;
            check!(notify(fd, 0, SIGEV_NONE, 0) == Ok(0), "registering");
            send(fd, b"first", 1).map_err(errno)?;
            check!(receive(fd, 8).is_ok(), "overtaking");
            send(fd, b"second", 1).map_err(errno)?;
            check!(ask(fd) == Err(EBUSY), "told of the second");
            give_way_until("a receive", || COUNT.load(Ordering::Acquire) == 1)?;
            parked()?;
            check!(sys(MQ_NOTIFY, &[fd, 0]) == Ok(0), "null");
            Ok(())
        })
    })
}

/// Wait until the receiver of [`super::waiting`] is parked.
fn parked() -> Result<(), String> {
    use super::waiting::{give_way_until, NAME};
    give_way_until("a receiver", || {
        mqueue::open(root(), NAME, (true, false), None)
            .is_ok_and(|(queue, _)| queue.receivers() == 1)
    })
}

/// A registration goes with its process: an address space equal to its own, as
/// a later process can have, is told nothing. Many of them, for the scan at
/// each end of a process.
pub fn forgets_the_dead() -> Result<(), String> {
    world(|| {
        make("q", 4, 8)?;
        for round in 0..200 {
            let waiter = process()?;
            let fd = open("q", O_RDWR, 0, None).map_err(errno)?;
            check!(ask(fd) == Ok(0), "round {round}: the last one's stayed");
            let aspace = task::aspace_of(waiter).ok_or("no address space")?;
            task::harness::switch_current(task::KERNEL_TASK);
            let (queue, _) =
                mqueue::open(root(), "q", (true, true), None).map_err(|e| format!("{e:?}"))?;
            check!(queue.registered(aspace), "round {round}: not there");
            task::harness::finish(waiter, 0);
            check!(task::reap_child_slot(waiter).is_some(), "not reaped");
            check!(!queue.registered(aspace), "round {round}: it stayed");
        }
        Ok(())
    })
}
