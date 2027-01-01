//! Opens that wait for the other side, each in a thread of its own.

use super::*;
use crate::sync::lock::Lock;
use crate::task::wait::WaitQueue;
use crate::task::{PriorityClass, WaitKind};
use core::sync::atomic::{AtomicU64, Ordering};

/// What the thread opens, and with which flags.
static JOB: Lock<Option<(String, u64)>> = Lock::new("tests::fifos::JOB", None);
/// What its open returned.
static OPENED: AtomicU64 = AtomicU64::new(WAITING);
/// What it then read, if it opened for reading.
static GOT: Lock<Vec<u8>> = Lock::new("tests::fifos::GOT", Vec::new());
/// The thread parks here once it is done.
static GATE: WaitQueue = WaitQueue::new(WaitKind::Sleep);

const WAITING: u64 = u64::MAX - 5000;

extern "C" fn opener() -> ! {
    let me = task::current();
    let job = JOB.lock().take();
    if let Some((path, flags)) = job {
        let fd = open(&path, flags);
        if fd < 64 {
            if flags & 3 == O_RDONLY {
                let got = read(fd, 64).unwrap_or_default();
                *GOT.lock() = got;
            }
            close(fd);
        }
        // A `-> !` function drops nothing on its own.
        drop(path);
        OPENED.store(fd, Ordering::Release);
    }
    loop {
        GATE.wait(me, None);
    }
}

/// A thread whose open of `path` waits.
pub(super) fn waiting(path: &str, flags: u64) -> Result<usize, String> {
    *JOB.lock() = Some((String::from(path), flags));
    OPENED.store(WAITING, Ordering::Release);
    GOT.lock().clear();
    task::set_blocked(false);
    let thread = task::kthread::spawn_kernel_thread("fifo-open", opener, PriorityClass::Realtime)
        .map_err(|error| format!("spawn: {error}"))?;
    task::switch::yield_now();
    check!(JOB.lock().is_none(), "the thread did not take its job");
    let opened = OPENED.load(Ordering::Acquire);
    check!(opened == WAITING, "the open did not wait: {opened:#x}");
    Ok(thread)
}

/// Let the thread go on, and end it: what its open returned.
pub(super) fn finished(thread: usize) -> u64 {
    task::switch::yield_now();
    let opened = OPENED.load(Ordering::Acquire);
    task::harness::finish(thread, 0);
    while task::reap_child().is_some() {}
    opened
}

pub fn open_waits() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/p");
        fifo(&path)?;
        let thread = waiting(&path, O_WRONLY)?;
        // The writer that waits is there already: this open does not wait.
        let reader = end(&path, O_RDONLY)?;
        let opened = finished(thread);
        check!(opened < 64, "{base}: the writer got {opened:#x}");
        check!(read(reader, 4) == Ok(Vec::new()), "{base}: it closed again");
        close(reader);

        let thread = waiting(&path, O_RDONLY)?;
        let writer = end(&path, O_WRONLY)?;
        check!(write(writer, b"hello") == 5, "{base}: write");
        let opened = finished(thread);
        check!(opened < 64, "{base}: the reader got {opened:#x}");
        check!(*GOT.lock() == b"hello", "{base}: {:?}", *GOT.lock());
        close(writer);
        unlink(&path)?;
    }
    nothing_open()?;
    data.check_clean()
}

/// A signal ends the wait and takes the half-made open with it.
pub fn interrupted() -> Result<(), String> {
    const EINTR: u64 = 4;
    let data = Data::new(0)?;
    fifo("/tmp/p")?;
    for flags in [O_RDONLY, O_WRONLY] {
        let thread = waiting("/tmp/p", flags)?;
        check!(fifo::live() == 1, "no FIFO while an open waits");
        task::harness::interrupt(thread);
        let opened = finished(thread);
        check!(opened == errno(EINTR), "{flags}: {opened:#x}");
        nothing_open()?;
        let alone = open_error("/tmp/p", O_WRONLY | O_NONBLOCK);
        check!(alone == errno(ENXIO), "{flags}: a reader is left behind");
    }
    unlink("/tmp/p")?;
    data.check_clean()
}

/// A writer that comes, writes and goes before the waiting reader runs: the
/// reader opens all the same, and gets what was written.
pub fn came_and_went() -> Result<(), String> {
    let data = Data::new(0)?;
    fifo("/tmp/p")?;
    let thread = waiting("/tmp/p", O_RDONLY)?;
    let writer = end("/tmp/p", O_WRONLY | O_NONBLOCK)?;
    check!(write(writer, b"brief") == 5, "write");
    close(writer);
    let opened = finished(thread);
    check!(opened < 64, "the reader got {opened:#x}");
    check!(*GOT.lock() == b"brief", "{:?}", *GOT.lock());
    unlink("/tmp/p")?;
    nothing_open()?;
    data.check_clean()
}
