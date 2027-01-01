//! Waiting for something to happen.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::*;
use crate::fs::watch::{Add, Wait, Watcher, CREATE, DELETE};
use crate::task::wait::WaitQueue;
use crate::task::{PriorityClass, WaitKind};

/// `poll` and edge-triggered `epoll` on a watcher.
pub fn poll() -> Result<(), String> {
    on_both(|dir| {
        const SYS_POLL: u64 = 7;
        const POLLIN: u64 = 1;
        let fd = watcher()?;
        mark(fd, dir, CREATE | DELETE)?;
        let ready = || {
            // `struct pollfd`: the descriptor, what is asked, what is there.
            let mut entry = [fd | (POLLIN | 4) << 32];
            let count = syscall(SYS_POLL, entry.as_mut_ptr() as u64, 1, 0, 0);
            (count, entry[0] >> 48)
        };
        check!(ready() == (0, 0), "ready: {:?}", ready());
        let epoll = syscall(291, 0, 0, 0, 0);
        let edge = [0x8000_0001u32, 7, 0];
        check!(
            syscall(233, epoll, 1, fd, edge.as_ptr() as u64) == 0,
            "epoll_ctl"
        );
        let edges = || {
            let mut event = [0u32; 3];
            syscall(232, epoll, event.as_mut_ptr() as u64, 1, 0)
        };
        check!(edges() == 0, "an edge at once");
        for name in ["a", "b"] {
            put(&format!("{dir}/{name}"), b"")?;
            check!(ready() == (1, POLLIN), "{name}: {:?}", ready());
            check!((edges(), edges()) == (1, 0), "{name}: no edge, or two");
        }
        told(fd)?;
        check!(ready() == (0, 0), "still ready");
        close(epoll);
        close(fd);
        Ok(())
    })
}

const DIR: &str = "/tmp/seen";
/// What the [`reader`] was told, and whether it is there.
pub(super) static COUNT: AtomicU32 = AtomicU32::new(0);
static READING: AtomicBool = AtomicBool::new(false);
static PARKED: WaitQueue = WaitQueue::new(WaitKind::Sleep);

/// Reads of changes to [`DIR`] until `stop` is made there.
extern "C" fn reader() -> ! {
    crate::arch::irq::disable();
    if let Ok(watcher) = Watcher::open(Id::ROOT) {
        let add = Add {
            mask: CREATE,
            ..Add::default()
        };
        if watcher.add(Id::ROOT, DIR, add).is_ok() {
            READING.store(true, Ordering::Release);
        }
        while let Ok(events) = watcher.read(Wait::Forever, |_| true) {
            COUNT.fetch_add(events.len() as u32, Ordering::AcqRel);
            if events.iter().any(|event| event.name == "stop") {
                break;
            }
        }
    }
    READING.store(false, Ordering::Release);
    loop {
        crate::arch::irq::disable();
        PARKED.wait_ns(task::current(), None);
    }
}

fn give_way_until(what: &str, done: impl Fn() -> bool) -> Result<(), String> {
    crate::tests::mqueue_suite::waiting::give_way_until(what, done)
}

/// A task parked in a read wakes for each change.
pub fn reader_wakes() -> Result<(), String> {
    const ROUNDS: u32 = 50;
    let data = Data::new(0)?;
    mkdir(DIR)?;
    COUNT.store(0, Ordering::Release);
    let slot = task::kthread::spawn_kernel_thread("watch", reader, PriorityClass::Normal)
        .map_err(|error| format!("spawn: {error}"))?;
    let result = give_way_until("the watch", || READING.load(Ordering::Acquire)).and_then(|()| {
        for round in 1..=ROUNDS {
            put(&format!("{DIR}/{round}"), b"")?;
            give_way_until("a change", || COUNT.load(Ordering::Acquire) == round)?;
        }
        Ok(())
    });
    let ended = put(&format!("{DIR}/stop"), b"")
        .and_then(|()| give_way_until("the end", || !READING.load(Ordering::Acquire)));
    task::harness::finish(slot, 0);
    PARKED.notify_all();
    result.and(ended)?;
    nothing_left()?;
    data.check_clean()
}

/// A signal that came while the reader was awake ends its wait, though it woke
/// nobody. The watcher itself is asked: a system call would go on to the
/// handler, for which the process here has no user frame.
pub fn signal_before_read() -> Result<(), String> {
    use crate::task::signal::{self, Disposition, SigInfo, SIGUSR1};
    let data = Data::new(0)?;
    mkdir(DIR)?;
    signal::harness::reset();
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
    let watcher = Watcher::open(Id::ROOT).map_err(|error| format!("{error:?}"))?;
    let soon = crate::arch::time::monotonic_ns() + 3_000_000_000;
    signal::set_blocked(me, 0);
    let read = watcher.read(Wait::Until(soon), |_| true).map(|_| ());
    signal::set_blocked(me, u64::MAX);
    drop(watcher);
    task::harness::switch_current(task::KERNEL_TASK);
    task::harness::reset();
    check!(read == Err(watch::Error::Interrupted), "{read:?}");
    nothing_left()?;
    data.check_clean()
}
