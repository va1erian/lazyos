//! The mount table under real concurrency: kernel threads parked inside a
//! stalled filesystem while others use other mounts, path walks racing
//! mounts and unmounts, and a soak with leak checks (see `mod.rs`).

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use super::*;
use crate::task::PriorityClass;

/// The table every thread of a test works on.
static TABLE: spin::Mutex<Option<Arc<Vfs>>> = spin::Mutex::new(None);
/// The stalled mount's behaviour, and the filesystem itself (for the
/// churner, which mounts it again).
static STALL: Stall = Stall::new();
static SLOW: spin::Mutex<Option<Arc<dyn Filesystem>>> = spin::Mutex::new(None);
/// Threads that finished, threads started (role numbers), and failures.
static DONE: AtomicUsize = AtomicUsize::new(0);
static NEXT: AtomicUsize = AtomicUsize::new(0);
static FAILED: spin::Mutex<Option<String>> = spin::Mutex::new(None);
/// The other-mount thread may go, and when it finished whether the stalled
/// call was still parked.
static GO: AtomicBool = AtomicBool::new(false);
static OTHER_DONE: AtomicBool = AtomicBool::new(false);
static OTHER_DURING_STALL: AtomicBool = AtomicBool::new(false);
static STALLED_READ_OK: AtomicBool = AtomicBool::new(false);
/// Churn rounds left; the workers stop once it is 0 and they are done.
static CHURN: AtomicU64 = AtomicU64::new(0);
static NAPS: WaitQueue = WaitQueue::new(WaitKind::Sleep);
static PARKED: WaitQueue = WaitQueue::new(WaitKind::Sleep);

fn nap_ns(ns: u64) {
    NAPS.wait_ns(task::current(), Some(monotonic_ns() + ns));
}

fn table() -> Arc<Vfs> {
    TABLE.lock().clone().expect("the test's table")
}

fn fail(what: String) {
    let mut failed = FAILED.lock();
    if failed.is_none() {
        *failed = Some(what);
    }
}

/// A thread's last act: count itself done, then park forever. It never
/// returns, so the caller drops what it holds first (a leaked `Arc` would
/// read as a leaked pin).
pub(super) fn finish_thread() -> ! {
    DONE.fetch_add(1, Ordering::Relaxed);
    let me = task::current();
    loop {
        x86_64::instructions::interrupts::disable();
        PARKED.wait_ns(me, None);
    }
}

/// Spawn `threads`, then run `watch` from the kernel task (interrupts on,
/// only the tick unmasked) until it answers true and all threads finished,
/// or `limit_ns`; then end and reap them.
pub(super) fn run(
    threads: &[extern "C" fn() -> !],
    limit_ns: u64,
    mut watch: impl FnMut() -> bool,
) -> Result<(), String> {
    use crate::arch::irqchip;
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    task::set_blocked(false);
    DONE.store(0, Ordering::Relaxed);
    NEXT.store(0, Ordering::Relaxed);
    *FAILED.lock() = None;
    let mut slots = Vec::new();
    for &entry in threads {
        let slot = task::kthread::spawn_kernel_thread("vfs-unlock", entry, PriorityClass::Normal)
            .map_err(|error| format!("spawn: {error}"))?;
        slots.push(slot);
    }
    let saved: [bool; 16] = core::array::from_fn(|l| irqchip::is_masked(l as u8));
    for line in 0..16u8 {
        irqchip::set_masked(line, line != 0);
    }
    task::relax::set_test_park(true);
    task::set_priority(task::KERNEL_TASK, PriorityClass::Realtime);
    let start = monotonic_ns();
    let mut timed_out = false;
    loop {
        let watched = watch();
        if watched && DONE.load(Ordering::Relaxed) == threads.len() {
            break;
        }
        if monotonic_ns() - start > limit_ns {
            timed_out = true;
            break;
        }
        task::idle_ns(monotonic_ns() + 200_000);
    }
    x86_64::instructions::interrupts::disable();
    task::set_priority(task::KERNEL_TASK, PriorityClass::Interactive);
    task::relax::set_test_park(false);
    for (line, masked) in saved.into_iter().enumerate() {
        irqchip::set_masked(line as u8, masked);
    }
    let done = DONE.load(Ordering::Relaxed);
    task::harness::switch_current(task::KERNEL_TASK);
    for &slot in &slots {
        task::harness::finish(slot, 0);
    }
    STALL.release();
    PARKED.notify_all();
    NAPS.notify_all();
    while task::reap_child().is_some() {}
    task::harness::reset();
    check!(
        !timed_out,
        "{done} of {} threads finished in {} ms",
        threads.len(),
        limit_ns / 1_000_000
    );
    if let Some(failure) = FAILED.lock().take() {
        return Err(failure);
    }
    Ok(())
}

/// Read `/slow/f`: parks inside the stalled filesystem.
extern "C" fn staller() -> ! {
    let read = table().read_file(ROOT, "/slow/f");
    STALLED_READ_OK.store(read.as_deref() == Ok(b"slow".as_slice()), Ordering::Relaxed);
    finish_thread()
}

/// Once told, use `/tmp` (another mount) end to end.
extern "C" fn other_mount() -> ! {
    while !GO.load(Ordering::Acquire) {
        nap_ns(100_000);
    }
    let vfs = table();
    let ok = vfs.create(ROOT, "/tmp/other", 0o644).is_ok()
        && vfs.write(ROOT, "/tmp/other", 0, b"fine") == Ok(4)
        && vfs.read_file(ROOT, "/tmp/other").as_deref() == Ok(b"fine".as_slice())
        && vfs.stat(ROOT, "/").is_ok()
        && vfs.unlink(ROOT, "/tmp/other").is_ok();
    if !ok {
        fail(String::from("the other mount's calls failed"));
    }
    OTHER_DURING_STALL.store(STALL.inside() == 1, Ordering::Relaxed);
    OTHER_DONE.store(true, Ordering::Release);
    drop(vfs);
    finish_thread()
}

/// What [`parked_case`] saw.
struct Parked {
    other_during_stall: bool,
    in_flight_during: usize,
    busy_unmount: Option<Result<(), FsError>>,
}

/// One thread parks in `/slow` (a filesystem opted in or not), another uses
/// `/tmp`; while the first is parked the kernel task tries the unmount.
fn parked_case(unlocked: bool) -> Result<(Parked, Arc<dyn Filesystem>), String> {
    STALL.reset();
    GO.store(false, Ordering::Relaxed);
    OTHER_DONE.store(false, Ordering::Relaxed);
    OTHER_DURING_STALL.store(false, Ordering::Relaxed);
    STALLED_READ_OK.store(false, Ordering::Relaxed);
    let fs: Arc<dyn Filesystem> = Arc::new(StallFs::new(&STALL, unlocked));
    let vfs = table_with(Arc::clone(&fs))?;
    vfs.create(ROOT, "/slow/f", 0o644).map_err(err)?;
    vfs.write(ROOT, "/slow/f", 0, b"slow").map_err(err)?;
    STALL.hold(3_000_000_000);
    *TABLE.lock() = Some(Arc::clone(&vfs));
    let mut seen = Parked {
        other_during_stall: false,
        in_flight_during: 0,
        busy_unmount: None,
    };
    let mut phase = 0;
    let mut since = 0;
    let result = run(&[staller, other_mount], 4_000_000_000, || {
        match phase {
            0 if STALL.inside() == 1 => {
                seen.in_flight_during = vfs::calls_in_flight();
                GO.store(true, Ordering::Release);
                since = monotonic_ns();
                phase = 1;
            }
            // Give the other thread 200 ms against the stall.
            1 if OTHER_DONE.load(Ordering::Acquire) || monotonic_ns() - since > 200_000_000 => {
                seen.other_during_stall = OTHER_DONE.load(Ordering::Acquire);
                seen.busy_unmount = vfs.try_unmount("/slow");
                STALL.release();
                phase = 2;
            }
            _ => {}
        }
        phase == 2
    });
    *TABLE.lock() = None;
    result?;
    Ok((seen, fs))
}

/// The tests' baseline of calls in flight (the suite itself makes none).
fn in_flight_settles(before: usize) -> Result<(), String> {
    let after = vfs::calls_in_flight();
    check!(
        after == before,
        "calls in flight: {before} before, {after} after"
    );
    Ok(())
}

/// A call parked in a stalled, opted-in filesystem holds nothing another
/// mount needs: `/tmp` answers while it waits, the stalled mount unmounts
/// while busy, the parked call finishes against the filesystem it pinned,
/// and the last pin frees it.
pub fn parked_call_spares_other_mounts() -> Result<(), String> {
    let before = vfs::calls_in_flight();
    let (seen, fs) = parked_case(true)?;
    check!(
        seen.other_during_stall && OTHER_DURING_STALL.load(Ordering::Relaxed),
        "/tmp waited for the stalled mount"
    );
    check!(
        seen.in_flight_during > before,
        "the parked call was not in flight"
    );
    check!(
        seen.busy_unmount == Some(Ok(())),
        "busy unmount: {:?}",
        seen.busy_unmount
    );
    check!(
        STALLED_READ_OK.load(Ordering::Relaxed),
        "the parked read did not finish against its pinned filesystem"
    );
    in_flight_settles(before)?;
    check!(
        Arc::strong_count(&fs) == 1,
        "pins left on the unmounted filesystem: {}",
        Arc::strong_count(&fs) - 1
    );
    Ok(())
}

/// The same with a filesystem that did not opt in: the parked call holds
/// the table, as every call did before, so `/tmp` and the unmount wait for
/// it. This is the behaviour the opt-in removes (and proves the test above
/// would catch a regression).
pub fn parked_call_held_table_when_not_opted_in() -> Result<(), String> {
    let before = vfs::calls_in_flight();
    let (seen, _fs) = parked_case(false)?;
    check!(
        !seen.other_during_stall,
        "/tmp answered while an unopted call held the table"
    );
    check!(
        seen.busy_unmount.is_none(),
        "the table was free under an unopted call: {:?}",
        seen.busy_unmount
    );
    check!(
        OTHER_DONE.load(Ordering::Relaxed),
        "/tmp never answered after the release"
    );
    in_flight_settles(before)
}

/// Walk `/m/a/...` over and over while `/m` is mounted and unmounted: the
/// root's `/m/a/b` says `R`, the mounted one's says `S`. Every answer must be
/// one of the two (or a name that is not there right now), and once it is
/// over, the caches agree with the root.
extern "C" fn walker() -> ! {
    let me = NEXT.fetch_add(1, Ordering::Relaxed);
    let vfs = table();
    let mut round = 0u32;
    while CHURN.load(Ordering::Acquire) > 0 || round < 50 {
        round += 1;
        match vfs.read_file(ROOT, "/m/a/b") {
            Ok(data) if data == b"R" || data == b"S" => {}
            Ok(data) => fail(format!("walker {me}: /m/a/b read {data:?}")),
            Err(FsError::NotFound) => {}
            Err(error) => fail(format!("walker {me}: read: {error:?}")),
        }
        let name = format!("/m/a/w{me}");
        match vfs.create(ROOT, &name, 0o644) {
            Ok(_) | Err(FsError::Exists) | Err(FsError::NotFound) => {}
            Err(error) => fail(format!("walker {me}: create: {error:?}")),
        }
        match vfs.unlink(ROOT, &name) {
            Ok(()) | Err(FsError::NotFound) => {}
            Err(error) => fail(format!("walker {me}: unlink: {error:?}")),
        }
        if let Ok(meta) = vfs.stat(ROOT, "/m/a/b") {
            if meta.size != 1 {
                fail(format!("walker {me}: /m/a/b size {}", meta.size));
            }
        }
        // Threads switch only where they park; with `/m` unmounted nothing
        // here does, and the churner would never run again.
        nap_ns(10_000);
    }
    drop(vfs);
    finish_thread()
}

/// Mount and unmount [`SLOW`] at `/m` (`/slow` for the soak) until the
/// rounds run out.
fn churn_at(point: &str, between_ns: u64) -> ! {
    let vfs = table();
    let fs = SLOW.lock().clone().expect("the churned filesystem");
    while CHURN.load(Ordering::Acquire) > 0 {
        if let Err(error) = vfs.unmount(point) {
            fail(format!("churn: unmount {point}: {error:?}"));
        }
        nap_ns(between_ns);
        if let Err(error) = vfs.mount(point, Arc::clone(&fs), MountFlags::default()) {
            fail(format!("churn: mount {point}: {error:?}"));
        }
        nap_ns(between_ns);
        CHURN.fetch_sub(1, Ordering::AcqRel);
    }
    drop((vfs, fs));
    finish_thread()
}

extern "C" fn churn_m() -> ! {
    churn_at("/m", 150_000)
}

extern "C" fn churn_slow() -> ! {
    churn_at("/slow", 2_000_000)
}

/// A file `rel` holding `body` on `fs`, its directories made.
fn plant(fs: &dyn Filesystem, dirs: &[&str], rel: &str, body: &[u8]) -> Result<(), String> {
    for dir in dirs {
        fs.mkdir(dir, 0o777, ROOT).map_err(err)?;
    }
    fs.create(rel, 0o666, ROOT).map_err(err)?;
    fs.write(rel, 0, body).map_err(err)?;
    Ok(())
}

pub fn walk_races_mount_unmount() -> Result<(), String> {
    STALL.reset();
    let before = vfs::calls_in_flight();
    let root = Arc::new(RamFs::new());
    plant(&*root, &["m", "m/a"], "m/a/b", b"R")?;
    let mounted = Arc::new(StallFs::new(&STALL, true));
    plant(&*mounted, &["a"], "a/b", b"S")?;
    let vfs = Vfs::new();
    vfs.mount("/", root.clone(), MountFlags::default())
        .map_err(err)?;
    vfs.mount("/m", mounted.clone(), MountFlags::default())
        .map_err(err)?;
    *TABLE.lock() = Some(Arc::new(vfs));
    *SLOW.lock() = Some(mounted.clone() as Arc<dyn Filesystem>);
    STALL.nap(20_000);
    CHURN.store(150, Ordering::Release);
    let result = run(&[walker, walker, churn_m], 20_000_000_000, || true);
    let vfs = TABLE.lock().take().expect("the table");
    *SLOW.lock() = None;
    result?;
    // The churner ends mounted; take it away and the root must answer, from
    // a cache that kept nothing of the mounted tree.
    vfs.unmount("/m").map_err(err)?;
    let meta = vfs.stat(ROOT, "/m/a/b").map_err(err)?;
    let direct = root.lookup("m/a/b").map_err(err)?;
    check!(
        meta.ino == direct.ino,
        "a stale inode {} (root's is {})",
        meta.ino,
        direct.ino
    );
    let data = vfs.read_file(ROOT, "/m/a/b").map_err(err)?;
    check!(data == b"R", "after the race /m/a/b reads {data:?}");
    check!(
        STALL.calls() > 100,
        "the mounted tree was walked {} times",
        STALL.calls()
    );
    in_flight_settles(before)?;
    check!(
        Arc::strong_count(&mounted) == 1,
        "pins left on the churned filesystem: {}",
        Arc::strong_count(&mounted) - 1
    );
    Ok(())
}

/// Soak worker: create, write, read back, rename, stat and unlink its own
/// files on `/tmp` and `/w` (which must always be right) and on `/slow`
/// (stalled, and mounted and unmounted under it: any answer but a wrong one).
extern "C" fn soak_worker() -> ! {
    let me = NEXT.fetch_add(1, Ordering::Relaxed);
    let vfs = table();
    let mut round = 0u32;
    while CHURN.load(Ordering::Acquire) > 0 || round < 40 {
        round += 1;
        for (dir, strict) in [("/tmp", true), ("/w", true), ("/slow", false)] {
            let body = format!("{me}:{round}:{dir}");
            let name = format!("{dir}/s{me}");
            let renamed = format!("{dir}/r{me}");
            let step = (|| -> Result<(), FsError> {
                vfs.create(ROOT, &name, 0o644)?;
                vfs.write(ROOT, &name, 0, body.as_bytes())?;
                let back = vfs.read_file(ROOT, &name)?;
                if back != body.as_bytes() {
                    return Err(FsError::Invalid);
                }
                vfs.rename(ROOT, &name, &renamed)?;
                if vfs.stat(ROOT, &renamed)?.size != body.len() as u64 {
                    return Err(FsError::Invalid);
                }
                vfs.unlink(ROOT, &renamed)
            })();
            match step {
                Ok(()) => {}
                Err(error) if strict => fail(format!("worker {me} round {round} {dir}: {error:?}")),
                // The mount moved under it (a name may even meet a file it
                // left on the other side): clear what it left, wherever.
                Err(_) => {
                    let _ = vfs.unlink(ROOT, &name);
                    let _ = vfs.unlink(ROOT, &renamed);
                }
            }
        }
        // As in `walker`: park once a round, mounted or not.
        nap_ns(10_000);
    }
    drop(vfs);
    finish_thread()
}

/// Soak: four workers across three mounts while `/slow` naps in every call
/// and is unmounted (busy) and mounted again 60 times. Nothing leaks: no pin,
/// no call in flight, no frame, and the strict mounts' caches agree with
/// their filesystems.
pub fn soak_stalled_mount() -> Result<(), String> {
    STALL.reset();
    let before = vfs::calls_in_flight();
    let frames = crate::mem::frame_stats().live();
    let slow: Arc<dyn Filesystem> = Arc::new(StallFs::new(&STALL, true));
    let vfs = table_with(Arc::clone(&slow))?;
    vfs.mkdir(ROOT, "/w", 0o777).map_err(err)?;
    *TABLE.lock() = Some(Arc::clone(&vfs));
    *SLOW.lock() = Some(Arc::clone(&slow));
    STALL.nap(500_000);
    CHURN.store(60, Ordering::Release);
    let started = monotonic_ns();
    let result = run(
        &[
            soak_worker,
            soak_worker,
            soak_worker,
            soak_worker,
            churn_slow,
        ],
        60_000_000_000,
        || true,
    );
    *TABLE.lock() = None;
    *SLOW.lock() = None;
    result?;
    let ms = (monotonic_ns() - started) / 1_000_000;
    crate::trace::test!(
        "vfs_unlock_soak_stalled_mount:INFO:ms={ms} slow_calls={}",
        STALL.calls()
    );
    for dir in ["/tmp", "/w"] {
        let left = vfs.readdir(ROOT, dir).map_err(err)?;
        check!(left.is_empty(), "{dir} kept {} entries", left.len());
    }
    check!(
        STALL.calls() > 200,
        "the stalled mount saw {} calls",
        STALL.calls()
    );
    in_flight_settles(before)?;
    vfs.unmount("/slow").map_err(err)?;
    drop(vfs);
    check!(
        Arc::strong_count(&slow) == 1,
        "pins left on the stalled filesystem: {}",
        Arc::strong_count(&slow) - 1
    );
    let after = crate::mem::frame_stats().live();
    check!(after <= frames + 16, "frames leaked: {frames} -> {after}");
    Ok(())
}
