//! A file unlinked (or renamed over) while open is parked under a hidden
//! name that its last close removes (`fs/openfile/unlink.rs`). Two ways it
//! could be left behind for good:
//!
//! * the last close lands between the unlink's decision that the file is
//!   open and its parking (`close_during_unlink`, `close_during_rename`): the
//!   close saw no hidden name to remove, so the parking must notice;
//! * the last close is made by a task being killed while another task holds
//!   the volume's names (`killed_close_reaps`): its removal must wait for
//!   the lock, not give up.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use super::threads::{finish_thread, nap_ns, run};
use super::*;
use crate::fs::openfile::{self, OpenFile};
use crate::fs::vfs::NamesGuard;

static HELD: YieldMutex<Option<Arc<OpenFile>>> = YieldMutex::named("orphans-held", None);
static SLOW_FS: YieldMutex<Option<Arc<dyn Filesystem>>> = YieldMutex::named("orphans-fs", None);

fn close_held() {
    let file = HELD.lock().take();
    drop(file);
}

/// Hidden names left in `/slow`.
fn hidden_left() -> Result<Vec<String>, String> {
    let entries = crate::fs::abi_readdir(ROOT, "/slow").map_err(err)?;
    Ok(entries
        .into_iter()
        .map(|entry| entry.name)
        .filter(|name| name.starts_with(crate::fs::hidden::PREFIX))
        .collect())
}

/// Run `body` with a ramfs at `/slow` of the Linux ABI table.
fn with_slow(body: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let slow: Arc<dyn Filesystem> = Arc::new(RamFs::new());
    *SLOW_FS.lock() = Some(Arc::clone(&slow));
    let shared = table_with(slow)?;
    let Ok(abi) = Arc::try_unwrap(shared) else {
        return Err(String::from("the table is shared"));
    };
    let previous = crate::fs::install_abi_for_test(abi);
    let result = body();
    *openfile::BEFORE_ORPHAN.lock() = None;
    *openfile::BEFORE_REGISTER.lock() = None;
    *openfile::AFTER_DISPLACE.lock() = None;
    *HELD.lock() = None;
    *SLOW_FS.lock() = None;
    crate::fs::restore_abi_for_test(previous);
    result
}

fn put(path: &str, data: &[u8]) -> Result<(), String> {
    crate::fs::abi_create(ROOT, path, 0o644).map_err(err)?;
    crate::fs::abi_write(ROOT, path, 0, data).map_err(err)?;
    Ok(())
}

fn hold_open(path: &str) -> Result<(), String> {
    *HELD.lock() = Some(OpenFile::open(path, true, false, false).map_err(err)?);
    Ok(())
}

/// The file's last close runs inside the unlink, after it found the file
/// open: no hidden name is left.
pub fn close_during_unlink() -> Result<(), String> {
    with_slow(|| {
        put("/slow/f", b"data")?;
        hold_open("/slow/f")?;
        *openfile::BEFORE_ORPHAN.lock() = Some(close_held);
        crate::fs::abi_unlink(ROOT, "/slow/f").map_err(err)?;
        *openfile::BEFORE_ORPHAN.lock() = None;
        let left = hidden_left()?;
        check!(left.is_empty(), "hidden names left: {left:?}");
        let gone = crate::fs::abi_stat(ROOT, "/slow/f");
        check!(gone.is_err(), "the unlinked name answers: {gone:?}");
        Ok(())
    })
}

/// The replaced file's last close runs inside a rename over it: no hidden
/// name is left and the name holds the renamed file.
pub fn close_during_rename() -> Result<(), String> {
    with_slow(|| {
        put("/slow/f", b"old")?;
        put("/slow/g", b"new")?;
        hold_open("/slow/f")?;
        *openfile::BEFORE_ORPHAN.lock() = Some(close_held);
        crate::fs::abi_rename(ROOT, "/slow/g", "/slow/f").map_err(err)?;
        *openfile::BEFORE_ORPHAN.lock() = None;
        let left = hidden_left()?;
        check!(left.is_empty(), "hidden names left: {left:?}");
        let read = crate::fs::abi_read(ROOT, "/slow/f");
        check!(
            read.as_deref() == Ok(b"new".as_slice()),
            "the name reads {read:?}"
        );
        Ok(())
    })
}

static HOLDING: AtomicBool = AtomicBool::new(false);
static LET_GO: AtomicBool = AtomicBool::new(false);
static CLOSING: AtomicBool = AtomicBool::new(false);
static CLOSED: AtomicBool = AtomicBool::new(false);

/// Hold `/slow`'s names shared (a call in flight) until told to let go.
extern "C" fn holder() -> ! {
    let fs = SLOW_FS.lock().clone();
    let held = fs.map(NamesGuard::shared);
    HOLDING.store(true, Ordering::Release);
    let deadline = monotonic_ns() + 3_000_000_000;
    while !LET_GO.load(Ordering::Acquire) && monotonic_ns() < deadline {
        nap_ns(100_000);
    }
    drop(held);
    finish_thread()
}

/// Close the unlinked file's last description as a task being killed.
extern "C" fn killed_closer() -> ! {
    while !HOLDING.load(Ordering::Acquire) {
        nap_ns(100_000);
    }
    crate::fs::vfs::doom_for_test(Some(task::current()));
    CLOSING.store(true, Ordering::Release);
    close_held();
    crate::fs::vfs::doom_for_test(None);
    CLOSED.store(true, Ordering::Release);
    finish_thread()
}

/// A killed task's last close of an unlinked file, while another task holds
/// the volume's names: the removal waits for them and leaves nothing.
pub fn killed_close_reaps() -> Result<(), String> {
    for flag in [&HOLDING, &LET_GO, &CLOSING, &CLOSED] {
        flag.store(false, Ordering::Relaxed);
    }
    with_slow(|| {
        put("/slow/f", b"data")?;
        hold_open("/slow/f")?;
        crate::fs::abi_unlink(ROOT, "/slow/f").map_err(err)?;
        check!(hidden_left()?.len() == 1, "the open file was not parked");
        let (mut since, mut early) = (None, false);
        let ran = run(&[holder, killed_closer], 5_000_000_000, || {
            let now = monotonic_ns();
            if since.is_none() && CLOSING.load(Ordering::Acquire) {
                since = Some(now);
            }
            if since.is_some_and(|since| now - since > 100_000_000)
                && !LET_GO.load(Ordering::Relaxed)
            {
                early = CLOSED.load(Ordering::Acquire);
                LET_GO.store(true, Ordering::Release);
            }
            LET_GO.load(Ordering::Relaxed)
        });
        crate::fs::vfs::doom_for_test(None);
        ran?;
        check!(!early, "the close did not wait for the names");
        let left = hidden_left()?;
        check!(left.is_empty(), "hidden names left: {left:?}");
        let pending = openfile::pending_reaps();
        check!(pending == 0, "{pending} removals pending");
        Ok(())
    })
}

const OTHER: Id = Id::new(2000, 2000);

/// Which [`openfile::RMDIR_STEP`] stage the closer runs in, and who removes.
static STAGE: AtomicU8 = AtomicU8::new(openfile::MOVING);
static AS_OTHER: AtomicBool = AtomicBool::new(false);
static IN_STEP: AtomicBool = AtomicBool::new(false);
static RMDIR_DONE: AtomicBool = AtomicBool::new(false);
static RMDIR_OK: AtomicBool = AtomicBool::new(false);

/// Inside the `rmdir`, its names held: let the closer close, and give it
/// time to read the file's name and wait for the names.
fn rmdir_step(stage: u8) {
    if stage != STAGE.load(Ordering::Relaxed) {
        return;
    }
    IN_STEP.store(true, Ordering::Release);
    let deadline = monotonic_ns() + 2_000_000_000;
    while !CLOSING.load(Ordering::Acquire) && monotonic_ns() < deadline {
        nap_ns(100_000);
    }
    nap_ns(50_000_000);
}

extern "C" fn remover() -> ! {
    let id = if AS_OTHER.load(Ordering::Relaxed) {
        OTHER
    } else {
        ROOT
    };
    let removed = crate::fs::abi_rmdir(id, "/slow/p/d");
    RMDIR_OK.store(removed.is_ok(), Ordering::Relaxed);
    RMDIR_DONE.store(true, Ordering::Release);
    finish_thread()
}

extern "C" fn step_closer() -> ! {
    let deadline = monotonic_ns() + 2_000_000_000;
    while !IN_STEP.load(Ordering::Acquire) && monotonic_ns() < deadline {
        nap_ns(100_000);
    }
    CLOSING.store(true, Ordering::Release);
    close_held();
    CLOSED.store(true, Ordering::Release);
    finish_thread()
}

/// `p/d` holding only a parked open file, whose last close runs inside an
/// `rmdir` of it at `stage`: no hidden name is left anywhere.
fn close_in_rmdir(stage: u8, as_other: bool) -> Result<(), String> {
    for flag in [&IN_STEP, &CLOSING, &CLOSED, &RMDIR_DONE, &RMDIR_OK] {
        flag.store(false, Ordering::Relaxed);
    }
    STAGE.store(stage, Ordering::Relaxed);
    AS_OTHER.store(as_other, Ordering::Relaxed);
    with_slow(|| {
        // `p` is the root's 0755: another user may not remove `p/d`.
        crate::fs::abi_mkdir(ROOT, "/slow/p", 0o755).map_err(err)?;
        crate::fs::abi_mkdir(ROOT, "/slow/p/d", 0o777).map_err(err)?;
        put("/slow/p/d/f", b"data")?;
        hold_open("/slow/p/d/f")?;
        crate::fs::abi_unlink(ROOT, "/slow/p/d/f").map_err(err)?;
        *openfile::RMDIR_STEP.lock() = Some(rmdir_step);
        let ran = run(&[remover, step_closer], 5_000_000_000, || {
            RMDIR_DONE.load(Ordering::Acquire) && CLOSED.load(Ordering::Acquire)
        });
        *openfile::RMDIR_STEP.lock() = None;
        ran?;
        check!(
            IN_STEP.load(Ordering::Relaxed),
            "the rmdir never reached its step"
        );
        let ok = RMDIR_OK.load(Ordering::Relaxed);
        check!(ok != as_other, "the rmdir answered ok={ok}");
        let mut left = hidden_left()?;
        if let Ok(entries) = crate::fs::abi_readdir(ROOT, "/slow/p/d") {
            left.extend(entries.into_iter().map(|entry| entry.name));
        }
        check!(left.is_empty(), "hidden names left: {left:?}");
        let pending = openfile::pending_reaps();
        check!(pending == 0, "{pending} removals pending");
        Ok(())
    })
}

/// The last close lands after the `rmdir` collected the parked file and
/// before it moved it to the mount's root.
pub fn close_before_rmdir_moves() -> Result<(), String> {
    close_in_rmdir(openfile::MOVING, false)
}

/// The last close lands while a refused `rmdir` has the parked file at the
/// mount's root, before it moves it back.
pub fn close_in_refused_rmdir() -> Result<(), String> {
    close_in_rmdir(openfile::MOVED, true)
}

static IN_OPEN: AtomicBool = AtomicBool::new(false);
static OPENED: AtomicBool = AtomicBool::new(false);
static UNLINKED: AtomicBool = AtomicBool::new(false);
static UNLINKED_EARLY: AtomicBool = AtomicBool::new(false);

/// Inside the open, checked but not registered: give an unlink time to run
/// (it ends early only if it did not wait for the names).
/// Other opens during the suite pass straight through.
fn open_parked(path: &str) {
    if path != "/slow/f" {
        return;
    }
    IN_OPEN.store(true, Ordering::Release);
    let deadline = monotonic_ns() + 200_000_000;
    while !UNLINKED.load(Ordering::Acquire) && monotonic_ns() < deadline {
        nap_ns(1_000_000);
    }
    UNLINKED_EARLY.store(UNLINKED.load(Ordering::Acquire), Ordering::Relaxed);
}

extern "C" fn opener() -> ! {
    if hold_open("/slow/f").is_err() {
        super::threads::fail(String::from("the open failed"));
    }
    OPENED.store(true, Ordering::Release);
    finish_thread()
}

extern "C" fn unlinker() -> ! {
    let deadline = monotonic_ns() + 2_000_000_000;
    while !IN_OPEN.load(Ordering::Acquire) && monotonic_ns() < deadline {
        nap_ns(100_000);
    }
    if crate::fs::abi_unlink(ROOT, "/slow/f").is_err() {
        super::threads::fail(String::from("the unlink failed"));
    }
    UNLINKED.store(true, Ordering::Release);
    finish_thread()
}

/// An unlink racing an open between its checks and its registration waits
/// for the open's names: it then finds the file open and parks it, so the
/// name the open checked never names a file freed under it.
pub fn unlink_waits_for_registration() -> Result<(), String> {
    for flag in [&IN_OPEN, &OPENED, &UNLINKED, &UNLINKED_EARLY] {
        flag.store(false, Ordering::Relaxed);
    }
    with_slow(|| {
        put("/slow/f", b"data")?;
        *openfile::BEFORE_REGISTER.lock() = Some(open_parked);
        let ran = run(&[opener, unlinker], 5_000_000_000, || {
            OPENED.load(Ordering::Acquire) && UNLINKED.load(Ordering::Acquire)
        });
        *openfile::BEFORE_REGISTER.lock() = None;
        ran?;
        check!(IN_OPEN.load(Ordering::Relaxed), "the open never parked");
        check!(
            !UNLINKED_EARLY.load(Ordering::Relaxed),
            "the unlink did not wait for the open's names"
        );
        check!(hidden_left()?.len() == 1, "the open file was not parked");
        close_held();
        let left = hidden_left()?;
        check!(left.is_empty(), "hidden names left: {left:?}");
        Ok(())
    })
}

static IN_DISPLACE: AtomicBool = AtomicBool::new(false);
static RENAME_DONE: AtomicBool = AtomicBool::new(false);
static RENAME_FAILED: AtomicBool = AtomicBool::new(false);

/// Inside the rename, `/slow/f` parked and the names held: let the closer
/// close, and give its removal time to read the hidden name and wait.
fn displaced_step() {
    IN_DISPLACE.store(true, Ordering::Release);
    let deadline = monotonic_ns() + 2_000_000_000;
    while !CLOSING.load(Ordering::Acquire) && monotonic_ns() < deadline {
        nap_ns(100_000);
    }
    nap_ns(50_000_000);
}

extern "C" fn failing_renamer() -> ! {
    let renamed = crate::fs::abi_rename(ROOT, "/slow/missing", "/slow/f");
    RENAME_FAILED.store(renamed == Err(FsError::NotFound), Ordering::Relaxed);
    RENAME_DONE.store(true, Ordering::Release);
    finish_thread()
}

extern "C" fn displace_closer() -> ! {
    let deadline = monotonic_ns() + 2_000_000_000;
    while !IN_DISPLACE.load(Ordering::Acquire) && monotonic_ns() < deadline {
        nap_ns(100_000);
    }
    CLOSING.store(true, Ordering::Release);
    close_held();
    CLOSED.store(true, Ordering::Release);
    finish_thread()
}

/// A rename of a missing source over an open file parks the file, fails,
/// and puts it back; its last close lands in between, so its removal waits
/// for the rename's names: it must find the file named again and leave it.
pub fn failed_rename_keeps_closed_file() -> Result<(), String> {
    for flag in [
        &IN_DISPLACE,
        &CLOSING,
        &CLOSED,
        &RENAME_DONE,
        &RENAME_FAILED,
    ] {
        flag.store(false, Ordering::Relaxed);
    }
    with_slow(|| {
        put("/slow/f", b"data")?;
        hold_open("/slow/f")?;
        *openfile::AFTER_DISPLACE.lock() = Some(displaced_step);
        let ran = run(&[failing_renamer, displace_closer], 5_000_000_000, || {
            RENAME_DONE.load(Ordering::Acquire) && CLOSED.load(Ordering::Acquire)
        });
        *openfile::AFTER_DISPLACE.lock() = None;
        ran?;
        check!(
            IN_DISPLACE.load(Ordering::Relaxed),
            "the rename never parked the file"
        );
        check!(
            RENAME_FAILED.load(Ordering::Relaxed),
            "the rename did not fail with NotFound"
        );
        let read = crate::fs::abi_read(ROOT, "/slow/f");
        check!(
            read.as_deref() == Ok(b"data".as_slice()),
            "/slow/f after the failed rename: {read:?}"
        );
        let left = hidden_left()?;
        check!(left.is_empty(), "hidden names left: {left:?}");
        let pending = openfile::pending_reaps();
        check!(pending == 0, "{pending} removals pending");
        Ok(())
    })
}
