//! The names lock and the checked open on a real ext2 volume, as uid 1000.
//!
//! ext2 is called with the mount table held, but an operation's walk and its
//! call take the table apart, so a task that parks between them (anywhere it
//! waits for the table on a busy box) let another task's rename in: the call
//! then reached a file the walk never checked. Every operation now holds the
//! volume's names shared from the walk through the call (`nameslock.rs`).
//! These tests park one there ([`walked`]) while a second thread renames
//! another user's `0600` secret over the name it checked: the rename waits,
//! and the read, the write or the open reaches the checked file. Holding no
//! names on ext2 (as before this change) reads the secret, writes into it,
//! or (the open checks the node it reached) fails with `Access`.
//!
//! The legacy layout's copy-up overlay at the Linux ABI root is writable
//! too, and holds its upper layer's names lock the same way
//! (`read_waits_on_overlay`).
//!
//! An `O_CREAT` open skips the check only for the file its create made, by
//! node: ext2 gives a freed inode number to the next file, with a new
//! generation, so a file that reused the number is checked
//! (`created_number_reused`).

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use super::threads::{finish_thread, nap_ns, run};
use super::*;
use crate::fs::openfile::OpenFile;
use crate::fs::overlay::Overlay;
use crate::fs::vfs::walked;

const OWNER: Id = Id::new(1000, 1000);
const OTHER: Id = Id::new(2000, 2000);

const READ: u8 = 0;
const WRITE: u8 = 1;
const OPEN: u8 = 2;

static ACT: AtomicU8 = AtomicU8::new(READ);
static GO: AtomicBool = AtomicBool::new(false);
static CHANGED: AtomicBool = AtomicBool::new(false);
static CHANGE_OK: AtomicBool = AtomicBool::new(false);
static GOT: YieldMutex<Option<Result<Vec<u8>, FsError>>> = YieldMutex::named("ext2-got", None);

/// A fresh ext2 volume, seeded.
fn volume() -> Result<Arc<dyn Filesystem>, String> {
    let (fs, _, _) = crate::tests::ext2_suite::mounted_in(2, 1024, 512)?;
    seed(fs)
}

/// A fresh copy-up overlay over an empty ramfs, seeded.
fn overlay() -> Result<Arc<dyn Filesystem>, String> {
    seed(Arc::new(Overlay::new(Arc::new(RamFs::new()))))
}

/// `d` (0777, not sticky) holding the caller's `x` and the other user's
/// `secret`.
fn seed(fs: Arc<dyn Filesystem>) -> Result<Arc<dyn Filesystem>, String> {
    fs.mkdir("d", 0o777, ROOT).map_err(err)?;
    fs.create("d/x", 0o644, OWNER).map_err(err)?;
    fs.write("d/x", 0, b"mine").map_err(err)?;
    fs.create("d/secret", 0o600, OTHER).map_err(err)?;
    fs.write("d/secret", 0, b"secret").map_err(err)?;
    Ok(fs)
}

/// Run `body` with `fs` at `/slow` of the Linux ABI table.
fn with_abi<T>(
    fs: &Arc<dyn Filesystem>,
    body: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let shared = table_with(Arc::clone(fs))?;
    let Ok(abi) = Arc::try_unwrap(shared) else {
        return Err(String::from("the table is shared"));
    };
    let previous = crate::fs::install_abi_for_test(abi);
    let result = body();
    crate::fs::restore_abi_for_test(previous);
    result
}

/// Read, write or open `/slow/d/x` as its owner, as a program's call goes.
extern "C" fn actor() -> ! {
    let path = "/slow/d/x";
    let got = match ACT.load(Ordering::Relaxed) {
        READ => crate::fs::abi_read(OWNER, path),
        WRITE => crate::fs::abi_write(OWNER, path, 0, b"pwned!").map(|_| Vec::new()),
        _ => OpenFile::open_as(OWNER, vfs::READ, None, path, true, false, false).and_then(|file| {
            let mut buf = [0u8; 8];
            file.read_at(0, &mut buf).map(|n| buf[..n].to_vec())
        }),
    };
    *GOT.lock() = Some(got);
    finish_thread()
}

/// Rename the other user's secret over the actor's name.
extern "C" fn renamer() -> ! {
    while !GO.load(Ordering::Acquire) {
        nap_ns(100_000);
    }
    let renamed = crate::fs::abi_rename(OWNER, "/slow/d/secret", "/slow/d/x");
    CHANGE_OK.store(renamed.is_ok(), Ordering::Relaxed);
    CHANGED.store(true, Ordering::Release);
    finish_thread()
}

/// Park the actor after its walk; once it is parked let the rename go, see
/// whether it finished within 300 ms (it must not), then release.
fn park_then_rename() -> Result<bool, String> {
    walked::arm();
    let (mut phase, mut since, mut early) = (0, 0, false);
    let ran = run(&[actor, renamer], 5_000_000_000, || {
        match phase {
            0 if walked::parked() == 1 => {
                GO.store(true, Ordering::Release);
                since = monotonic_ns();
                phase = 1;
            }
            1 if monotonic_ns() - since > 300_000_000 => {
                early = CHANGED.load(Ordering::Acquire);
                walked::release();
                phase = 2;
            }
            _ => {}
        }
        phase == 2
    });
    walked::release();
    ran.map(|()| early)
}

fn race(act: u8, fs: Result<Arc<dyn Filesystem>, String>) -> Result<(), String> {
    ACT.store(act, Ordering::Relaxed);
    for flag in [&GO, &CHANGED, &CHANGE_OK] {
        flag.store(false, Ordering::Relaxed);
    }
    *GOT.lock() = None;
    let fs = fs?;
    let early = with_abi(&fs, park_then_rename)?;
    let got = GOT.lock().take();
    check!(!early, "the rename did not wait for the parked call");
    check!(CHANGE_OK.load(Ordering::Relaxed), "the rename failed");
    let want = if act == WRITE { &b""[..] } else { b"mine" };
    check!(
        got.as_ref().map(|got| got.as_deref()) == Some(Ok(want)),
        "the owner's call reached {got:?}, not its own file"
    );
    let mut buf = [0u8; 8];
    let n = fs.read("d/x", 0, &mut buf).map_err(err)?;
    check!(
        &buf[..n] == b"secret",
        "the other user's file reads {:?} after the race",
        &buf[..n]
    );
    Ok(())
}

/// A read parked between its walk and its call.
pub fn read_waits_on_ext2() -> Result<(), String> {
    race(READ, volume())
}

/// A read parked between its walk and its call, on the legacy overlay.
pub fn read_waits_on_overlay() -> Result<(), String> {
    race(READ, overlay())
}

/// A write parked between its walk and its call.
pub fn write_waits_on_ext2() -> Result<(), String> {
    race(WRITE, volume())
}

/// An open (no `O_CREAT`) parked between its walk and its call.
pub fn open_waits_on_ext2() -> Result<(), String> {
    race(OPEN, volume())
}

/// Create a file, unlink it, let the other user create one that gets the
/// same inode number and rename it over the name: the creator's open with
/// the first create's [`vfs::Created`] is refused.
pub fn created_number_reused() -> Result<(), String> {
    let fs = volume()?;
    with_abi(&fs, || {
        let both = vfs::READ | vfs::WRITE;
        let (meta, made) =
            crate::fs::abi_create_identified(OWNER, "/slow/d/new", 0o644).map_err(err)?;
        crate::fs::abi_unlink(OWNER, "/slow/d/new").map_err(err)?;
        let theirs = crate::fs::abi_create(OTHER, "/slow/d/theirs", 0o600).map_err(err)?;
        check!(
            theirs.ino == meta.ino,
            "ext2 gave inode {} after freeing {}",
            theirs.ino,
            meta.ino
        );
        crate::fs::abi_write(OTHER, "/slow/d/theirs", 0, b"secret").map_err(err)?;
        crate::fs::abi_rename(OWNER, "/slow/d/theirs", "/slow/d/new").map_err(err)?;
        let opened = OpenFile::open_as(OWNER, both, Some(made), "/slow/d/new", true, true, false);
        check!(
            opened.as_ref().err() == Some(&FsError::Access),
            "the open with a stale create got {:?}",
            opened.as_ref().map(|file| file.path())
        );
        // Nothing in between: the creator's own 0o200 file opens.
        let (_, mine) =
            crate::fs::abi_create_identified(OWNER, "/slow/d/own", 0o200).map_err(err)?;
        let own = OpenFile::open_as(OWNER, both, Some(mine), "/slow/d/own", true, true, false);
        check!(own.is_ok(), "the creator's own 0o200 file: {:?}", own.err());
        Ok(())
    })
}
