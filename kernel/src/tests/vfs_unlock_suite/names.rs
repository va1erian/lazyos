//! The names lock on a filesystem called without the table (`vfs/nameslock.rs`):
//! a name change waits for every operation that walked and is calling, so a
//! rename never puts another file under a name a caller checked, and an
//! unlink never decides "not open" while an open is between its call and its
//! registration. Making `Vfs::guarded` take no shared hold fails both.

use core::sync::atomic::{AtomicBool, Ordering};

use super::threads::{finish_thread, run, table, TABLE};
use super::*;
use crate::fs::openfile::OpenFile;
use crate::fs::vfs::NamesGuard;

pub(super) static NAMES: Stall = Stall::new();
static GO: AtomicBool = AtomicBool::new(false);
static CHANGED: AtomicBool = AtomicBool::new(false);
static CHANGE_OK: AtomicBool = AtomicBool::new(false);
static READ_BACK: YieldMutex<Option<Result<Vec<u8>, FsError>>> =
    YieldMutex::named("names-read", None);
static OPENED: YieldMutex<Option<Result<Arc<OpenFile>, FsError>>> =
    YieldMutex::named("names-open", None);
static FS: YieldMutex<Option<Arc<dyn Filesystem>>> = YieldMutex::named("names-fs", None);

const OWNER: Id = Id::new(1000, 1000);

fn reset() {
    NAMES.reset();
    for flag in [&GO, &CHANGED, &CHANGE_OK] {
        flag.store(false, Ordering::Relaxed);
    }
    *READ_BACK.lock() = None;
    *OPENED.lock() = None;
}

/// Park the first call in the stub; once it is parked, let the name change
/// go, see whether it finished within 300 ms (it must not), then release.
fn stall_then_change(threads: &[extern "C" fn() -> !]) -> Result<bool, String> {
    NAMES.hold_calls(3_000_000_000, 1);
    let (mut phase, mut since, mut early) = (0, 0, false);
    run(threads, 5_000_000_000, || {
        match phase {
            0 if NAMES.inside() == 1 => {
                GO.store(true, Ordering::Release);
                since = monotonic_ns();
                phase = 1;
            }
            1 if monotonic_ns() - since > 300_000_000 => {
                early = CHANGED.load(Ordering::Acquire);
                NAMES.release();
                phase = 2;
            }
            _ => {}
        }
        phase == 2
    })?;
    Ok(early)
}

extern "C" fn reader() -> ! {
    let vfs = table();
    *READ_BACK.lock() = Some(vfs.read_file(OWNER, "/slow/d/x"));
    drop(vfs);
    finish_thread()
}

/// Rename another user's `0600` file over the reader's own name, holding the
/// names exclusive as `fs::abi_rename` does.
extern "C" fn renamer() -> ! {
    while !GO.load(Ordering::Acquire) {
        super::threads::nap_ns(100_000);
    }
    let vfs = table();
    let fs = FS.lock().clone().expect("the stub");
    let renamed = {
        let _names = NamesGuard::exclusive(fs).ok().flatten();
        vfs.rename(OWNER, "/slow/d/secret", "/slow/d/x")
    };
    CHANGE_OK.store(renamed.is_ok(), Ordering::Relaxed);
    CHANGED.store(true, Ordering::Release);
    drop(vfs);
    finish_thread()
}

/// The reader checked `/slow/d/x` (its own file) and is parked in the read;
/// a rename of another user's secret over that name waits for it.
pub fn rename_waits_for_checked_read() -> Result<(), String> {
    reset();
    let fs = Arc::new(StallFs::new(&NAMES, true));
    fs.inner.mkdir("d", 0o777, ROOT).map_err(err)?;
    fs.inner.create("d/x", 0o644, OWNER).map_err(err)?;
    fs.inner.write("d/x", 0, b"mine").map_err(err)?;
    fs.inner
        .create("d/secret", 0o600, Id::new(2000, 2000))
        .map_err(err)?;
    fs.inner.write("d/secret", 0, b"secret").map_err(err)?;
    let vfs = table_with(Arc::clone(&fs) as Arc<dyn Filesystem>)?;
    vfs.stat(ROOT, "/slow/d/x").map_err(err)?;
    *TABLE.lock() = Some(Arc::clone(&vfs));
    *FS.lock() = Some(fs);
    let early = stall_then_change(&[reader, renamer]);
    *TABLE.lock() = None;
    *FS.lock() = None;
    NAMES.reset();
    let early = early?;
    let read = READ_BACK.lock().take();
    check!(!early, "the rename did not wait for the parked read");
    check!(CHANGE_OK.load(Ordering::Relaxed), "the rename failed");
    check!(
        read == Some(Ok(b"mine".to_vec())),
        "the reader got {read:?} for its own file"
    );
    Ok(())
}

extern "C" fn opener() -> ! {
    *OPENED.lock() = Some(OpenFile::open("/slow/f", true, false, false));
    finish_thread()
}

extern "C" fn unlinker() -> ! {
    while !GO.load(Ordering::Acquire) {
        super::threads::nap_ns(100_000);
    }
    CHANGE_OK.store(
        crate::fs::abi_unlink(ROOT, "/slow/f").is_ok(),
        Ordering::Relaxed,
    );
    CHANGED.store(true, Ordering::Release);
    finish_thread()
}

/// An open parked in the stub's `open_node` and an unlink of its name
/// (through the Linux ABI table, as a program's are): the unlink waits until
/// the open registered, then finds the file open and parks it, so the
/// descriptor still reads it.
pub fn unlink_waits_for_open() -> Result<(), String> {
    reset();
    let fs = Arc::new(StallFs::new(&NAMES, true));
    fs.inner.create("f", 0o644, ROOT).map_err(err)?;
    fs.inner.write("f", 0, b"data").map_err(err)?;
    let shared = table_with(Arc::clone(&fs) as Arc<dyn Filesystem>)?;
    let Ok(abi) = Arc::try_unwrap(shared) else {
        return Err(String::from("the table is shared"));
    };
    let previous = crate::fs::install_abi_for_test(abi);
    let warmed = crate::fs::abi_stat(ROOT, "/slow/f");
    let early = warmed
        .map_err(err)
        .and_then(|_| stall_then_change(&[opener, unlinker]));
    let opened = OPENED.lock().take();
    let back = opened
        .as_ref()
        .and_then(|file| file.as_ref().ok())
        .map(|file| {
            let mut buf = [0u8; 8];
            let read = file.read_at(0, &mut buf);
            (read.map(|n| buf[..n].to_vec()), file.path())
        });
    drop(opened);
    NAMES.reset();
    crate::fs::restore_abi_for_test(previous);
    let early = early?;
    check!(!early, "the unlink did not wait for the parked open");
    check!(CHANGE_OK.load(Ordering::Relaxed), "the unlink failed");
    let Some((read, path)) = back else {
        return Err(String::from("the open failed"));
    };
    check!(
        read == Ok(b"data".to_vec()),
        "the open file reads {read:?} after the unlink (path {path})"
    );
    check!(
        path != "/slow/f",
        "the unlinked file still answers to its name"
    );
    Ok(())
}

/// Open the caller's own `/slow/d/x` for reading, as `open(2)` does.
extern "C" fn checked_opener() -> ! {
    let opened = OpenFile::open_as(OWNER, vfs::READ, None, "/slow/d/x", true, false, false);
    *OPENED.lock() = Some(opened);
    finish_thread()
}

/// Rename another user's `0600` secret over the opener's name, through the
/// Linux ABI table as a program's rename goes.
extern "C" fn abi_renamer() -> ! {
    while !GO.load(Ordering::Acquire) {
        super::threads::nap_ns(100_000);
    }
    let renamed = crate::fs::abi_rename(OWNER, "/slow/d/secret", "/slow/d/x");
    CHANGE_OK.store(renamed.is_ok(), Ordering::Relaxed);
    CHANGED.store(true, Ordering::Release);
    finish_thread()
}

/// A non-root open parked in its permission walk of its own file, and a
/// rename of another user's secret over that name: the open's check and
/// the open itself are one step under the names lock, so the descriptor is
/// of the checked file, never the secret. Checking before the hold (as
/// `open(2)` once did) hands over the secret.
pub fn open_checks_under_names() -> Result<(), String> {
    reset();
    let fs = Arc::new(StallFs::new(&NAMES, true));
    fs.inner.mkdir("d", 0o777, ROOT).map_err(err)?;
    fs.inner.create("d/x", 0o644, OWNER).map_err(err)?;
    fs.inner.write("d/x", 0, b"mine").map_err(err)?;
    let secret = Id::new(2000, 2000);
    fs.inner.create("d/secret", 0o600, secret).map_err(err)?;
    fs.inner.write("d/secret", 0, b"secret").map_err(err)?;
    let shared = table_with(Arc::clone(&fs) as Arc<dyn Filesystem>)?;
    let Ok(abi) = Arc::try_unwrap(shared) else {
        return Err(String::from("the table is shared"));
    };
    let previous = crate::fs::install_abi_for_test(abi);
    // Nothing is cached: the open's first call is a lookup in its walk.
    let early = stall_then_change(&[checked_opener, abi_renamer]);
    let opened = OPENED.lock().take();
    let back = opened
        .as_ref()
        .and_then(|file| file.as_ref().ok())
        .map(|file| {
            let mut buf = [0u8; 8];
            file.read_at(0, &mut buf).map(|n| buf[..n].to_vec())
        });
    let failed = opened
        .as_ref()
        .and_then(|file| file.as_ref().err().copied());
    drop(opened);
    NAMES.reset();
    crate::fs::restore_abi_for_test(previous);
    let early = early?;
    check!(!early, "the rename did not wait for the parked open");
    check!(CHANGE_OK.load(Ordering::Relaxed), "the rename failed");
    check!(
        back == Some(Ok(b"mine".to_vec())),
        "the open got {back:?} (error {failed:?}), not the checked file"
    );
    Ok(())
}
