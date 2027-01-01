//! Tasks that really wait for a message, or for room.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use super::*;
use crate::arch::time::monotonic_ns;
use crate::ipc::mqueue::{Error, Until};
use crate::task::wait::WaitQueue;
use crate::task::{PriorityClass, WaitKind};

pub(super) const NAME: &str = "between";

/// What the [`receiver`] got: how many, and the priorities added up.
pub(super) static COUNT: AtomicU32 = AtomicU32::new(0);
pub(super) static SUM: AtomicU64 = AtomicU64::new(0);
/// Whether the other task is at it, and when it is to stop.
static BUSY: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static PARKED: WaitQueue = WaitQueue::new(WaitKind::Sleep);

/// Park for good; the harness ends the task.
fn park() -> ! {
    BUSY.store(false, Ordering::Release);
    loop {
        crate::arch::irq::disable();
        PARKED.wait_ns(task::current(), None);
    }
}

/// Receives until it is told to stop by an empty message.
extern "C" fn receiver() -> ! {
    crate::arch::irq::disable();
    if let Ok((queue, _)) = mqueue::open(root(), NAME, (true, false), None) {
        while let Ok(message) = queue.receive(Some(Until::Forever)) {
            if message.data.is_empty() {
                break;
            }
            SUM.fetch_add(u64::from(message.priority), Ordering::AcqRel);
            COUNT.fetch_add(1, Ordering::AcqRel);
        }
    }
    park()
}

/// Sends numbered messages until it is stopped.
extern "C" fn sender() -> ! {
    crate::arch::irq::disable();
    if let Ok((queue, _)) = mqueue::open(root(), NAME, (false, true), None) {
        while !STOP.load(Ordering::Acquire) {
            let message = Message {
                priority: 0,
                data: COUNT.load(Ordering::Acquire).to_le_bytes().to_vec(),
            };
            if queue.send(message, Some(Until::Forever)).is_err() {
                break;
            }
            COUNT.fetch_add(1, Ordering::AcqRel);
        }
    }
    park()
}

/// Let the other tasks run until `done`.
pub(super) fn give_way_until(what: &str, done: impl Fn() -> bool) -> Result<(), String> {
    const LIMIT_NS: u64 = 10_000_000_000;
    let quiet = crate::tests::lines::Quiet::new(true);
    let start = monotonic_ns();
    let mut over = done();
    while !over && monotonic_ns() - start < LIMIT_NS {
        crate::arch::irq::enable();
        task::idle_ns(monotonic_ns() + 200_000);
        crate::arch::irq::disable();
        over = done();
    }
    quiet.restore();
    check!(over, "{what}: nothing happened");
    Ok(())
}

/// Start `entry` and run `body` beside it; `end` makes it come to its end.
fn beside(
    entry: extern "C" fn() -> !,
    body: impl FnOnce(usize) -> Result<(), String>,
    end: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    COUNT.store(0, Ordering::Release);
    SUM.store(0, Ordering::Release);
    STOP.store(false, Ordering::Release);
    BUSY.store(true, Ordering::Release);
    let slot = task::kthread::spawn_kernel_thread("mqueue", entry, PriorityClass::Normal)
        .map_err(|error| format!("spawn: {error}"))?;
    let result = body(slot);
    let ended = end().and_then(|()| give_way_until("the end", || !BUSY.load(Ordering::Acquire)));
    task::harness::finish(slot, 0);
    PARKED.notify_all();
    result.and(ended)
}

/// Run `body` with a task that receives from `fd`'s queue, called [`NAME`].
pub(super) fn with_receiver(
    fd: u64,
    body: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    with_receiver_at(fd, |_| body())
}

/// The same; `body` is given the task's slot.
pub(super) fn with_receiver_at(
    fd: u64,
    body: impl FnOnce(usize) -> Result<(), String>,
) -> Result<(), String> {
    beside(receiver, body, || {
        send(fd, b"", 0).map_err(errno)?;
        Ok(())
    })
}

/// Run `body` with a task that keeps `fd`'s queue full.
pub(super) fn with_sender(
    fd: u64,
    body: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    beside(
        sender,
        |_| body(),
        || {
            STOP.store(true, Ordering::Release);
            while BUSY.load(Ordering::Acquire) {
                // Room for the one it may still wait to send.
                if attributes(fd).map_err(errno)?[3] > 0 {
                    receive(fd, 8).map_err(errno)?;
                }
                give_way_until("its last message", || {
                    !BUSY.load(Ordering::Acquire) || attributes(fd).is_ok_and(|attr| attr[3] > 0)
                })?;
            }
            Ok(())
        },
    )
}

/// A wait that nobody ends: a time gone by, one to come, a bad one, and no
/// wait at all.
pub fn timeouts() -> Result<(), String> {
    world(|| {
        let fd = make("q", 1, 8)?;
        let past = Some([0, 0]);
        let bad = [[-1, 0], [0, -1], [0, 1_000_000_000]];
        check!(receive_until(fd, 8, past) == Err(ETIMEDOUT), "empty, past");
        for until in bad {
            let got = receive_until(fd, 8, Some(until)).map(|_| ());
            check!(got == Err(EINVAL), "{until:?}: {got:?}");
        }
        check!(send_until(fd, b"a", 0, past) == Ok(0), "room, past");
        check!(send_until(fd, b"a", 0, past) == Err(ETIMEDOUT), "full");
        check!(receive_until(fd, 8, past).is_ok(), "a message, past");

        let (seconds, nanos) = crate::wallclock::now_ns();
        let soon = i64::from(nanos) + 30_000_000;
        let until = [seconds + soon / 1_000_000_000, soon % 1_000_000_000];
        let start = monotonic_ns();
        let got = receive_until(fd, 8, Some(until)).map(|_| ());
        let took = monotonic_ns() - start;
        check!(got == Err(ETIMEDOUT), "30 ms: {got:?}");
        check!(took >= 25_000_000, "over after {took} ns");

        let quick = open("q", O_RDWR | O_NONBLOCK, 0, None).map_err(errno)?;
        check!(receive(quick, 8) == Err(EAGAIN), "empty");
        check!(send(quick, b"a", 0) == Ok(0), "room");
        check!(send(quick, b"a", 0) == Err(EAGAIN), "full");
        Ok(())
    })
}

/// A task parked on an empty queue gets what is sent.
pub fn receiver_wakes() -> Result<(), String> {
    world(|| {
        let fd = make(NAME, 1, 8)?;
        with_receiver(fd, || {
            for round in 1..=50u32 {
                send(fd, b"m", round).map_err(errno)?;
                give_way_until("a receive", || COUNT.load(Ordering::Acquire) == round)?;
            }
            let sum = SUM.load(Ordering::Acquire);
            check!(sum == 50 * 51 / 2, "other messages: {sum}");
            Ok(())
        })
    })
}

/// A task parked on a full queue sends when there is room, in order.
pub fn sender_wakes() -> Result<(), String> {
    world(|| {
        let fd = make(NAME, 2, 8)?;
        with_sender(fd, || {
            for round in 0..50u32 {
                give_way_until("a send", || attributes(fd).is_ok_and(|attr| attr[3] == 2))?;
                let got = receive(fd, 8).map_err(errno)?.1;
                check!(got == round.to_le_bytes(), "round {round}: {got:?}");
            }
            Ok(())
        })
    })
}

/// A signal that comes while a waiting task is awake, to look at the clock,
/// wakes nobody: the wait must see it before it parks again. Here it is there
/// from the start, which is the same place in the loop.
pub fn signal_before_the_park() -> Result<(), String> {
    use crate::task::signal::{self, bit, Disposition, SigInfo, SIGCHLD, SIGUSR1};
    world(|| {
        let me = super::notify::process()?;
        make("q", 1, 8)?;
        let handler = Disposition::Handler {
            handler: 0x40_1000,
            flags: 0,
            restorer: 0x40_2000,
            mask: 0,
        };
        signal::set_action(me, SIGUSR1, handler).map_err(|error| format!("{error:?}"))?;
        let info = SigInfo::user(me, 0);
        signal::kill(me, me as i64, SIGUSR1, info).map_err(|error| format!("{error:?}"))?;
        let until = [crate::wallclock::now_ns().0 + 2, 0];
        // The queue itself: a system call that answers `EINTR` goes on to the
        // handler, for which this process has no user frame.
        let (queue, _) =
            mqueue::open(root(), "q", (true, true), None).map_err(|e| format!("{e:?}"))?;
        let wait = Some(Until::Wall(until[0] as u64, 0));
        let message = || Message {
            priority: 0,
            data: b"a".to_vec(),
        };
        // A child's end is no reason to stop, unless a handler is there for it.
        signal::kill(me, me as i64, SIGCHLD, info).map_err(|error| format!("{error:?}"))?;
        let bits = bit(SIGCHLD) | bit(SIGUSR1);
        check!(signal::pending(me) & bits == bits, "not pending");
        signal::set_blocked(me, bit(SIGUSR1));
        check!(!signal::wait_forestalled(me), "SIGCHLD ends a wait");
        signal::set_action(me, SIGCHLD, handler).map_err(|error| format!("{error:?}"))?;
        check!(signal::wait_forestalled(me), "a handled one does not");
        signal::set_action(me, SIGCHLD, Disposition::Default)
            .map_err(|error| format!("{error:?}"))?;
        // Blocked, it ends nothing.
        let blocked = queue.receive(Some(Until::At(0))).map(drop);
        signal::set_blocked(me, 0);
        let empty = queue.receive(wait).map(drop);
        let sent = queue.send(message(), wait);
        let full = queue.send(message(), wait);
        let asleep = process::linux::realtime_sleep_for_test(until[0] as u64, 0);
        // Too late to be early: the time has come.
        let over = process::linux::realtime_sleep_for_test(1, 0);
        signal::set_blocked(me, u64::MAX);
        check!(blocked == Err(Error::TimedOut), "blocked: {blocked:?}");
        check!(empty == Err(Error::Interrupted), "receive: {empty:?}");
        check!(sent == Ok(()), "a send with room: {sent:?}");
        check!(full == Err(Error::Interrupted), "send: {full:?}");
        check!(
            asleep == EINTR.wrapping_neg(),
            "clock_nanosleep: {asleep:?}"
        );
        check!(over == 0, "a past clock_nanosleep: {over:?}");
        Ok(())
    })
}
