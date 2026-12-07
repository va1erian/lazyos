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

use core::sync::atomic::{AtomicBool, Ordering};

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
