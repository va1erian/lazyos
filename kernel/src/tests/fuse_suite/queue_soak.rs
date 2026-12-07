//! The FUSE request queue under real concurrent waiters. Several kernel
//! threads read their own files on one provider over and over, so they
//! queue for its one request slot; the daemon naps before every answer, so
//! the queue is long. Meanwhile waiters are doomed (as a fatal signal
//! would): first the one at the front, then the last of three or more, each
//! with others still queued, then one after another wherever they stand; and
//! the provider is unregistered and registered again while tickets are
//! queued. Checked: the slot is taken in ticket order, waiters left from
//! the front and from behind it while others waited, nothing is left in a
//! queue, the provider is alive and blamed for no timeout, and every
//! thread's last read succeeds.

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use super::*;
use crate::fs as vfsapi;
use crate::tests::vfs_unlock_suite::threads::{fail, finish_thread, nap_ns, run as run_threads};

const THREADS: usize = 6;
const ROUNDS: usize = 40;
const BODY: usize = 300;

static NEXT_ME: AtomicUsize = AtomicUsize::new(0);
/// Each thread's task, plus one (0: not started).
static TASK_OF: [AtomicUsize; THREADS] = [const { AtomicUsize::new(0) }; THREADS];
static INDEX: AtomicUsize = AtomicUsize::new(0);
static ROUNDS_DONE: AtomicUsize = AtomicUsize::new(0);
static FINAL: AtomicBool = AtomicBool::new(false);
static FINAL_OK: AtomicUsize = AtomicUsize::new(0);
static CALLS: AtomicU64 = AtomicU64::new(0);
static ERRORS: AtomicU64 = AtomicU64::new(0);

fn path(me: usize) -> String {
    format!("/mnt/q/f{me}")
}

/// The daemon: a nap before each answer lets the queue grow behind it.
fn napping(index: usize) {
    nap_ns(100_000);
    if test_hook::queued(index) {
        serve(index);
    }
}

extern "C" fn waiter() -> ! {
    let me = NEXT_ME.fetch_add(1, Ordering::Relaxed);
    TASK_OF[me].store(task::current() + 1, Ordering::Release);
    let (path, body) = (path(me), pattern(BODY, me as u8));
    for _ in 0..ROUNDS {
        CALLS.fetch_add(1, Ordering::Relaxed);
        match vfsapi::vfs_read(Id::ROOT, &path) {
            Ok(data) if data == body => {}
            Ok(data) => fail(format!("{path} read {} wrong bytes", data.len())),
            // Doomed, or the provider was replaced meanwhile.
            Err(_) => {
                ERRORS.fetch_add(1, Ordering::Relaxed);
                test_hook::set_doomed(false);
            }
        }
        nap_ns(30_000);
    }
    ROUNDS_DONE.fetch_add(1, Ordering::Release);
    while !FINAL.load(Ordering::Acquire) {
        nap_ns(200_000);
    }
    match vfsapi::vfs_read(Id::ROOT, &path) {
        Ok(data) if data == body => {
            FINAL_OK.fetch_add(1, Ordering::Relaxed);
        }
        other => fail(format!("last read of {path}: {:?}", other.map(|d| d.len()))),
    }
    finish_thread()
}

/// Where the controller is: dooming, provider unregistered, registered again.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Dooming,
    Unregistered,
    Registered,
}

fn setup() -> Result<(), String> {
    fresh_tasks();
    test_hook::recycle_all();
    let native = crate::fs::install_native_for_test(table(true));
    let abi = crate::fs::install_abi_for_test(table(true));
    *SAVED.lock() = Some(Saved { native, abi });
    let owner = task::KERNEL_TASK;
    let index = fuse::register(owner, "q", MountFlags::default(), false)
        .map_err(|e| format!("register: {e:?}"))?;
    INDEX.store(index, Ordering::Relaxed);
    *FAKE.lock() = Some(Fake {
        index,
        owner,
        mode: Mode::Normal,
        fs: MemFs::new(4 << 20, 4100, DAEMON_UID, DAEMON_UID, clock),
        served: 0,
        ops: Vec::new(),
        buffers: Buffers::new(),
    });
    test_hook::set_server(Some(serve));
    for me in 0..THREADS {
        vfsapi::vfs_create(Id::ROOT, &path(me), 0o644).map_err(|e| format!("create: {e:?}"))?;
        vfsapi::vfs_write(Id::ROOT, &path(me), 0, &pattern(BODY, me as u8))
            .map_err(|e| format!("write: {e:?}"))?;
    }
    NEXT_ME.store(0, Ordering::Relaxed);
    for task in &TASK_OF {
        task.store(0, Ordering::Relaxed);
    }
    for counter in [&ROUNDS_DONE, &FINAL_OK] {
        counter.store(0, Ordering::Relaxed);
    }
    for counter in [&CALLS, &ERRORS] {
        counter.store(0, Ordering::Relaxed);
    }
    FINAL.store(false, Ordering::Relaxed);
    test_hook::set_server(Some(napping));
    Ok(())
}

/// Doom the waiter at the front of a queue of two or more, then, once it
/// left, the last of three or more: each leaves from a known place with
/// others behind or ahead of it (one taking the slot meanwhile leaves the
/// last behind one). False once both are doomed.
fn doom_by_place(placed: &mut u8) -> bool {
    let index = INDEX.load(Ordering::Relaxed);
    let waiting = test_hook::waiters(index);
    let at = match *placed {
        0 if waiting >= 2 => Some(0),
        1 if waiting >= 3 && test_hook::queue_counts().1 > 0 => Some(waiting - 1),
        0 | 1 => None,
        _ => return false,
    };
    if let Some(task) = at.and_then(|at| test_hook::waiter_task(index, at)) {
        test_hook::doom(task);
        *placed += 1;
    }
    true
}

/// One step of the controller, run between the threads' turns.
fn control(stage: &mut Stage, placed: &mut u8, doomed: &mut usize, last: &mut u64) -> bool {
    if ROUNDS_DONE.load(Ordering::Acquire) == THREADS {
        test_hook::undoom_all();
        FINAL.store(true, Ordering::Release);
        return true;
    }
    if doom_by_place(placed) {
        return false;
    }
    let now = crate::arch::clock::monotonic_ns();
    if now - *last > 2_000_000 {
        *last = now;
        let task = TASK_OF[*doomed % THREADS].load(Ordering::Acquire);
        if task != 0 {
            test_hook::doom(task - 1);
        }
        *doomed += 1;
    }
    let halfway = CALLS.load(Ordering::Relaxed) > (THREADS * ROUNDS / 2) as u64;
    match *stage {
        Stage::Dooming if halfway => {
            let unregistered = fuse::unregister(INDEX.load(Ordering::Relaxed), task::KERNEL_TASK);
            if unregistered.is_ok() {
                *stage = Stage::Unregistered;
            }
        }
        Stage::Unregistered => {
            let again = fuse::register(task::KERNEL_TASK, "q", MountFlags::default(), false);
            if let Ok(index) = again {
                INDEX.store(index, Ordering::Relaxed);
                with_fake(|fake| fake.index = index);
                *stage = Stage::Registered;
            }
        }
        _ => {}
    }
    false
}

pub fn queue_soak() -> Result<(), String> {
    setup()?;
    let first = INDEX.load(Ordering::Relaxed);
    let (mut stage, mut placed, mut doomed, mut last) = (Stage::Dooming, 0, 0, 0);
    let threads = [waiter as extern "C" fn() -> !; THREADS];
    let result = run_threads(&threads, 60_000_000_000, || {
        control(&mut stage, &mut placed, &mut doomed, &mut last)
    });
    test_hook::set_server(Some(serve));
    let index = INDEX.load(Ordering::Relaxed);
    let queued = test_hook::waiters(first) + test_hook::waiters(index);
    let (alive, timeouts) = test_hook::alive(index);
    let (out_of_order, front, behind) = test_hook::queue_counts();
    teardown();
    result?;
    crate::trace::test!(
        "fuse_queue_soak:INFO:calls={} errors={} doomed={doomed} left_front={front} left_behind={behind}",
        CALLS.load(Ordering::Relaxed),
        ERRORS.load(Ordering::Relaxed)
    );
    check!(
        stage == Stage::Registered,
        "the provider was not registered again"
    );
    check!(
        out_of_order == 0,
        "{out_of_order} tickets took the slot out of order"
    );
    check!(placed == 2, "doomed {placed} waiters by place, not 2");
    check!(
        front > 0 && behind > 0,
        "waiters left from the front {front} and behind it {behind} times"
    );
    check!(queued == 0, "{queued} tickets left queued");
    check!(alive && timeouts == 0, "alive {alive}, {timeouts} timeouts");
    let last_ok = FINAL_OK.load(Ordering::Relaxed);
    check!(
        last_ok == THREADS,
        "{last_ok} of {THREADS} last reads succeeded"
    );
    Ok(())
}
