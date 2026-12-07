//! Names locks of two filesystem instances in one task (`vfs/nameslock.rs`,
//! one instance at a time).
//!
//! A rename holds its target's names exclusive, then looks for open files
//! under both names, which takes the source's names shared. Renames
//! `/tmp/a -> /slow/b` and `/slow/c -> /tmp/d` in two threads, each parked
//! after taking its own, would wait for each other forever, and every caller
//! of either volume behind them. A rename across instances is refused
//! with `EXDEV` before any names lock is taken (a link, which takes no
//! second instance's, after its own checks)
//! (`rename_across_instances`), and a task holding one instance's names is
//! never made to wait for another instance's: it gets it free or `Io`
//! (`other_instance_refused`).

use core::sync::atomic::{AtomicBool, Ordering};

use super::threads::{finish_thread, nap_ns, run};
use super::*;
use crate::fs::openfile::OpenFile;
use crate::fs::vfs::{walked, NamesGuard};

static A_DONE: AtomicBool = AtomicBool::new(false);
static GO: AtomicBool = AtomicBool::new(false);
static RESULTS: YieldMutex<[Option<Result<(), FsError>>; 2]> =
    YieldMutex::named("across-results", [None, None]);

/// Rename from `/tmp` onto the ext2 volume (whose target is open).
extern "C" fn into_volume() -> ! {
    let renamed = crate::fs::abi_rename(ROOT, "/tmp/a", "/slow/b");
    RESULTS.lock()[0] = Some(renamed);
    A_DONE.store(true, Ordering::Release);
    finish_thread()
}

/// Rename from the ext2 volume onto `/tmp` (whose target is open).
extern "C" fn out_of_volume() -> ! {
    while !GO.load(Ordering::Acquire) {
        nap_ns(100_000);
    }
    let renamed = crate::fs::abi_rename(ROOT, "/slow/c", "/tmp/d");
    RESULTS.lock()[1] = Some(renamed);
    finish_thread()
}

fn files() -> Result<(), String> {
    for path in ["/tmp/a", "/slow/b", "/slow/c", "/tmp/d"] {
        crate::fs::abi_create(ROOT, path, 0o644).map_err(err)?;
    }
    Ok(())
}

/// The first rename is parked in its first walk (if it gets that far)
/// before the second starts; then both must end with `EXDEV`.
fn both_renames() -> Result<(), String> {
    files()?;
    let b = OpenFile::open("/slow/b", true, false, false).map_err(err)?;
    let d = OpenFile::open("/tmp/d", true, false, false).map_err(err)?;
    walked::arm();
    let mut since = None;
    let ran = run(&[into_volume, out_of_volume], 5_000_000_000, || {
        let now = monotonic_ns();
        if since.is_none() && (walked::parked() == 1 || A_DONE.load(Ordering::Acquire)) {
            GO.store(true, Ordering::Release);
            since = Some(now);
        }
        let released = since.is_some_and(|since| now - since > 300_000_000);
        if released {
            walked::release();
        }
        released
    });
    walked::release();
    drop((b, d));
    ran?;
    let results = RESULTS.lock().clone();
    let cross = Some(Err(FsError::CrossDevice));
    check!(
        results[0] == cross && results[1] == cross,
        "renames across instances: {results:?}"
    );
    let linked = crate::fs::abi_link(ROOT, "/tmp/a", "/slow/x");
    check!(
        linked == Err(FsError::CrossDevice),
        "link across instances: {linked:?}"
    );
    Ok(())
}

pub fn rename_across_instances() -> Result<(), String> {
    A_DONE.store(false, Ordering::Relaxed);
    GO.store(false, Ordering::Relaxed);
    *RESULTS.lock() = [None, None];
    let (volume, _, _) = crate::tests::ext2_suite::mounted_in(2, 1024, 512)?;
    let shared = table_with(volume)?;
    let Ok(abi) = Arc::try_unwrap(shared) else {
        return Err(String::from("the table is shared"));
    };
    let previous = crate::fs::install_abi_for_test(abi);
    let result = both_renames();
    crate::fs::restore_abi_for_test(previous);
    result
}

/// Without contention: holding another instance's names exclusive, a call
/// on `/slow` (shared, free at once) goes through and a rename there
/// (exclusive beside exclusive) fails with `Io`; holding another's shared,
/// the rename goes through.
fn uncontended(vfs: &Vfs, other: &Arc<dyn Filesystem>) -> Result<(), String> {
    {
        let _held = NamesGuard::exclusive(Arc::clone(other)).map_err(err)?;
        let read = vfs.read_file(ROOT, "/slow/f");
        check!(
            read.is_ok(),
            "read beside another's exclusive hold: {read:?}"
        );
        let renamed = vfs.rename(ROOT, "/slow/f", "/slow/g");
        check!(
            renamed == Err(FsError::Io),
            "rename beside another's exclusive hold: {renamed:?}"
        );
    }
    let _held = NamesGuard::shared(Arc::clone(other)).map_err(err)?;
    let renamed = vfs.rename(ROOT, "/slow/f", "/slow/g");
    check!(
        renamed.is_ok(),
        "rename beside another's shared hold: {renamed:?}"
    );
    Ok(())
}

static HOLDING: AtomicBool = AtomicBool::new(false);
static LET_GO: AtomicBool = AtomicBool::new(false);
static SLOW_FS: YieldMutex<Option<Arc<dyn Filesystem>>> = YieldMutex::named("across-fs", None);

/// Hold `/slow`'s names exclusive until told to let go (3 s at most).
extern "C" fn holder() -> ! {
    let fs = SLOW_FS.lock().clone();
    let held = fs.map(NamesGuard::exclusive);
    HOLDING.store(true, Ordering::Release);
    let deadline = monotonic_ns() + 3_000_000_000;
    while !LET_GO.load(Ordering::Acquire) && monotonic_ns() < deadline {
        nap_ns(100_000);
    }
    drop(held);
    finish_thread()
}

/// With `/slow`'s names held exclusive by another thread: a task holding
/// another instance's names (either mode) gets `Io` at once from a call on
/// `/slow`, where waiting could close a cycle.
fn contended(vfs: &Arc<Vfs>, other: &Arc<dyn Filesystem>) -> Result<(), String> {
    HOLDING.store(false, Ordering::Relaxed);
    LET_GO.store(false, Ordering::Relaxed);
    let mut seen: Vec<(Result<Vec<u8>, FsError>, u64)> = Vec::new();
    let ran = run(&[holder], 5_000_000_000, || {
        if HOLDING.load(Ordering::Acquire) && seen.is_empty() {
            for exclusive in [true, false] {
                let other = Arc::clone(other);
                let held = if exclusive {
                    NamesGuard::exclusive(other)
                } else {
                    NamesGuard::shared(other)
                };
                let start = monotonic_ns();
                let read = vfs.read_file(ROOT, "/slow/g");
                seen.push((read, monotonic_ns() - start));
                drop(held);
            }
            LET_GO.store(true, Ordering::Release);
        }
        !seen.is_empty()
    });
    *SLOW_FS.lock() = None;
    ran?;
    for (read, ns) in seen {
        check!(
            read == Err(FsError::Io) && ns < 100_000_000,
            "a call beside another instance's hold, its own held by another task: {read:?} after {ns} ns"
        );
    }
    Ok(())
}

pub fn other_instance_refused() -> Result<(), String> {
    let slow: Arc<dyn Filesystem> = Arc::new(RamFs::new());
    let vfs = table_with(Arc::clone(&slow))?;
    vfs.create(ROOT, "/slow/f", 0o644).map_err(err)?;
    let other: Arc<dyn Filesystem> = Arc::new(RamFs::new());
    uncontended(&vfs, &other)?;
    *SLOW_FS.lock() = Some(slow);
    contended(&vfs, &other)
}
