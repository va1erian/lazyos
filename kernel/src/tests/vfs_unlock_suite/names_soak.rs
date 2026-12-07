//! The names lock under load: readers and writers of one filesystem's names
//! take it thousands of times, parking while they hold it, writers nesting
//! exclusive and shared holds. No reader may ever hold it beside a writer,
//! no writer beside another, every writer gets through a stream of readers,
//! and afterwards nobody holds it or waits for it.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::threads::{fail, finish_thread, nap_ns, run};
use super::*;
use crate::fs::vfs::NamesGuard;

static SOAK: Stall = Stall::new();
static FS: YieldMutex<Option<Arc<dyn Filesystem>>> = YieldMutex::named("names-soak", None);
static READING: AtomicUsize = AtomicUsize::new(0);
static WRITING: AtomicBool = AtomicBool::new(false);
static WRITES: AtomicUsize = AtomicUsize::new(0);

const ROUNDS: usize = 400;
const READERS: usize = 3;
const WRITERS: usize = 2;

fn fs() -> Arc<dyn Filesystem> {
    FS.lock().clone().expect("the soak's filesystem")
}

/// Hold `fs`'s names; a refused hold fails the soak.
fn hold(fs: &Arc<dyn Filesystem>, exclusive: bool) -> Option<NamesGuard> {
    let fs = Arc::clone(fs);
    let held = if exclusive {
        NamesGuard::exclusive(fs)
    } else {
        NamesGuard::shared(fs)
    };
    let held = held.ok().flatten();
    if held.is_none() {
        fail(String::from("a names hold was refused"));
    }
    held
}

extern "C" fn reader() -> ! {
    let fs = fs();
    for round in 0..ROUNDS {
        let names = hold(&fs, false);
        if WRITING.load(Ordering::Acquire) {
            fail(String::from("a reader held the names beside a writer"));
        }
        READING.fetch_add(1, Ordering::AcqRel);
        if round % 3 == 0 {
            nap_ns(20_000);
        }
        READING.fetch_sub(1, Ordering::AcqRel);
        drop(names);
        if round % 5 == 0 {
            nap_ns(10_000);
        }
    }
    drop(fs);
    finish_thread()
}

extern "C" fn writer() -> ! {
    let fs = fs();
    for round in 0..ROUNDS / 4 {
        let outer = hold(&fs, true);
        if READING.load(Ordering::Acquire) != 0 || WRITING.swap(true, Ordering::AcqRel) {
            fail(String::from(
                "a writer held the names beside another holder",
            ));
        }
        // A name change looks names up (shared) and may nest (exclusive).
        let inner = hold(&fs, true);
        let looked = hold(&fs, false);
        if round % 2 == 0 {
            nap_ns(20_000);
        }
        drop(looked);
        drop(inner);
        WRITING.store(false, Ordering::Release);
        WRITES.fetch_add(1, Ordering::Relaxed);
        drop(outer);
        nap_ns(10_000);
    }
    drop(fs);
    finish_thread()
}

pub fn names_lock_soak() -> Result<(), String> {
    SOAK.reset();
    READING.store(0, Ordering::Relaxed);
    WRITING.store(false, Ordering::Relaxed);
    WRITES.store(0, Ordering::Relaxed);
    let stub = Arc::new(StallFs::new(&SOAK, true));
    *FS.lock() = Some(Arc::clone(&stub) as Arc<dyn Filesystem>);
    let mut threads: Vec<extern "C" fn() -> !> = Vec::new();
    threads.extend([reader as extern "C" fn() -> !; READERS]);
    threads.extend([writer as extern "C" fn() -> !; WRITERS]);
    let result = run(&threads, 30_000_000_000, || true);
    *FS.lock() = None;
    result?;
    let writes = WRITES.load(Ordering::Relaxed);
    check!(
        writes == WRITERS * (ROUNDS / 4),
        "{writes} of {} writer rounds finished",
        WRITERS * (ROUNDS / 4)
    );
    let idle = stub.names().is_some_and(|names| names.idle_for_test());
    check!(idle, "the names lock is still held or waited for");
    Ok(())
}
