//! The caches against mutations in the same table while a lookup is parked
//! in the filesystem: what the lookup read before the change must never be
//! cached after it. Removing the freshness check (`Table::fresh`) fails the
//! first test; moving a mutation's generation bump before its call fails the
//! second.

use core::sync::atomic::{AtomicBool, Ordering};

use super::threads::{finish_thread, nap_ns, run, table, TABLE};
use super::*;

pub(super) static STALE: Stall = Stall::new();
static STALE_TABLE: YieldMutex<Option<Arc<Vfs>>> = YieldMutex::named("stale-table", None);
static FIRED: AtomicBool = AtomicBool::new(false);
static ACTED_OK: AtomicBool = AtomicBool::new(false);
static GO: AtomicBool = AtomicBool::new(false);

/// `/slow` a stub on [`STALE`] holding `f` (4 bytes), already in the cache
/// down to `/slow` itself.
fn setup() -> Result<(Arc<StallFs>, Arc<Vfs>), String> {
    STALE.reset();
    FIRED.store(false, Ordering::Relaxed);
    ACTED_OK.store(false, Ordering::Relaxed);
    GO.store(false, Ordering::Relaxed);
    let fs = Arc::new(StallFs::new(&STALE, true));
    fs.inner.create("f", 0o644, ROOT).map_err(err)?;
    fs.inner.write("f", 0, b"abcd").map_err(err)?;
    let vfs = table_with(Arc::clone(&fs) as Arc<dyn Filesystem>)?;
    vfs.stat(ROOT, "/slow").map_err(err)?;
    *STALE_TABLE.lock() = Some(Arc::clone(&vfs));
    Ok((fs, vfs))
}

fn teardown() {
    STALE.reset();
    *STALE_TABLE.lock() = None;
}

/// After the lookup of `f` read its 4 bytes, and before it returns: the
/// same table truncates `f` to 9.
fn truncate_inside(op: Op, rel: &str) {
    if op != Op::Lookup || rel != "f" || FIRED.swap(true, Ordering::Relaxed) {
        return;
    }
    let vfs = STALE_TABLE.lock().clone();
    let done = vfs.is_some_and(|vfs| vfs.truncate(ROOT, "/slow/f", 9).is_ok());
    ACTED_OK.store(done, Ordering::Relaxed);
}

pub fn lookup_parked_across_mutation() -> Result<(), String> {
    let (_fs, vfs) = setup()?;
    STALE.act(truncate_inside);
    let first = vfs.stat(ROOT, "/slow/f").map_err(err)?;
    let second = vfs.stat(ROOT, "/slow/f").map_err(err)?;
    teardown();
    check!(
        FIRED.load(Ordering::Relaxed) && ACTED_OK.load(Ordering::Relaxed),
        "the truncate inside the lookup did not run"
    );
    check!(
        first.size == 4,
        "the parked lookup read {} bytes",
        first.size
    );
    check!(
        second.size == 9,
        "the cache kept what the lookup read before the truncate: {} bytes",
        second.size
    );
    Ok(())
}

/// Inside the truncate's own call, before it parks: drop `f` from the cache
/// (as another table's change would), so a lookup now misses, and let it go.
fn forget_inside(op: Op, rel: &str) {
    if op != Op::Truncate || rel != "f" || FIRED.swap(true, Ordering::Relaxed) {
        return;
    }
    if let Some(vfs) = STALE_TABLE.lock().clone() {
        vfs.invalidate("/slow/f");
    }
    GO.store(true, Ordering::Release);
}

extern "C" fn truncater() -> ! {
    let vfs = table();
    ACTED_OK.store(vfs.truncate(ROOT, "/slow/f", 9).is_ok(), Ordering::Relaxed);
    drop(vfs);
    finish_thread()
}

/// Once the truncate is parked in its call: stat `f`, which reads the old
/// size and parks in turn, waking after the truncate settled.
extern "C" fn looker() -> ! {
    while !GO.load(Ordering::Acquire) {
        nap_ns(100_000);
    }
    let vfs = table();
    let _ = vfs.stat(ROOT, "/slow/f");
    drop(vfs);
    finish_thread()
}

/// A lookup that took its token while a truncate was in its call, read the
/// old size before the truncate wrote, and tries to cache it after the
/// truncate settled: the truncate's bump, made after its call, refuses it.
pub fn lookup_straddles_mutation() -> Result<(), String> {
    let (_fs, vfs) = setup()?;
    *TABLE.lock() = Some(Arc::clone(&vfs));
    STALE.act(forget_inside);
    STALE.nap(20_000_000);
    let result = run(&[truncater, looker], 5_000_000_000, || true);
    STALE.nap(0);
    *TABLE.lock() = None;
    let after = vfs.stat(ROOT, "/slow/f");
    teardown();
    result?;
    check!(
        ACTED_OK.load(Ordering::Relaxed) && FIRED.load(Ordering::Relaxed),
        "the truncate did not run"
    );
    let size = after.map_err(err)?.size;
    check!(
        size == 9,
        "the cache kept the size read before the truncate: {size}"
    );
    Ok(())
}

extern "C" fn writer() -> ! {
    let vfs = table();
    let size = if super::threads::NEXT.fetch_add(1, Ordering::Relaxed) == 0 {
        3
    } else {
        7
    };
    for _ in 0..30 {
        if let Err(error) = vfs.truncate(ROOT, "/slow/f", size) {
            super::threads::fail(format!("truncate to {size}: {error:?}"));
        }
        if let Err(error) = vfs.stat(ROOT, "/slow/f") {
            super::threads::fail(format!("stat: {error:?}"));
        }
    }
    drop(vfs);
    finish_thread()
}

/// Two writers truncate one opted-in file to different sizes, over and over,
/// every call napping: afterwards the cache agrees with the file.
pub fn two_writers_one_file() -> Result<(), String> {
    let (fs, vfs) = setup()?;
    *TABLE.lock() = Some(Arc::clone(&vfs));
    STALE.nap(500_000);
    let result = run(&[writer, writer], 30_000_000_000, || true);
    STALE.nap(0);
    *TABLE.lock() = None;
    let cached = vfs.stat(ROOT, "/slow/f");
    let real = fs.inner.lookup("f");
    teardown();
    result?;
    let (cached, real) = (cached.map_err(err)?.size, real.map_err(err)?.size);
    check!(
        cached == real,
        "the cache says {cached} bytes, the file has {real}"
    );
    Ok(())
}
