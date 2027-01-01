//! Watches set while the names they are for go from file to file.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::*;
use crate::fs::vfs::AttrRequest;
use crate::fs::watch::{Add, Error, Wait, Watcher, ATTRIB, MODIFY};
use crate::fs::{abi_rename, abi_setattr, abi_truncate};
use crate::tests::vfs_unlock_suite::threads::{fail, finish_thread, nap_ns, run};

const NAME: &str = "/tmp/race/name";
/// A file everybody may read, and one that only root may.
const OPEN: &str = "/tmp/race/open";
const SECRET: &str = "/tmp/race/secret";
const USER: Id = Id::new(1000, 1000);
/// Enough watches set, and adds refused.
const WANTED: u32 = 400;

static STOP: AtomicBool = AtomicBool::new(false);
/// Watches set, adds refused, and changes to the secret that were told.
static SET: AtomicU32 = AtomicU32::new(0);
static REFUSED: AtomicU32 = AtomicU32::new(0);
static LEAKED: AtomicU32 = AtomicU32::new(0);

fn pause() {
    nap_ns(50_000);
}

/// Watches [`NAME`] over and over as a user who may not read the secret.
extern "C" fn adder() -> ! {
    let add = Add {
        mask: MODIFY | ATTRIB,
        ..Add::default()
    };
    while !STOP.load(Ordering::Acquire) {
        let Ok(watcher) = Watcher::open(USER) else {
            fail(String::from("no watcher"));
            break;
        };
        for _ in 0..8 {
            match watcher.add(USER, NAME, add) {
                Ok(_) => drop(SET.fetch_add(1, Ordering::AcqRel)),
                Err(Error::File(_)) => drop(REFUSED.fetch_add(1, Ordering::AcqRel)),
                Err(error) => fail(format!("the add: {error:?}")),
            }
            pause();
            let events = watcher.read(Wait::No, |_| true).unwrap_or_default();
            let leaked = events.iter().filter(|event| event.kind & MODIFY != 0);
            LEAKED.fetch_add(leaked.count() as u32, Ordering::AcqRel);
        }
    }
    finish_thread()
}

/// Gives the name to the two files in turn. Only the secret is written to.
extern "C" fn trader() -> ! {
    let mut round = 0;
    while !STOP.load(Ordering::Acquire) {
        round += 1;
        if let Err(error) = trade(round) {
            fail(format!("round {round}: {error:?}"));
            break;
        }
    }
    finish_thread()
}

fn trade(round: u64) -> Result<(), crate::fs::vfs::FsError> {
    abi_rename(Id::ROOT, OPEN, NAME)?;
    pause();
    abi_setattr(Id::ROOT, NAME, AttrRequest::Mode(0o644))?;
    abi_rename(Id::ROOT, NAME, OPEN)?;
    abi_rename(Id::ROOT, SECRET, NAME)?;
    pause();
    abi_truncate(Id::ROOT, NAME, round % 2)?;
    abi_rename(Id::ROOT, NAME, SECRET)
}

/// A watch is on the file that was judged, whatever takes its name meanwhile:
/// nobody hears of the secret.
pub fn add_against_renames() -> Result<(), String> {
    const LIMIT_NS: u64 = 60_000_000_000;
    let data = Data::new(0)?;
    shared_dir("/tmp/race", 0o755)?;
    for (path, mode) in [(OPEN, 0o644), (SECRET, 0o600)] {
        put(path, b"")?;
        check!(path_call(SYS_CHMOD, path, mode) == 0, "chmod {path}");
    }
    let counts = [&SET, &REFUSED, &LEAKED];
    for count in counts {
        count.store(0, Ordering::Release);
    }
    STOP.store(false, Ordering::Release);
    *watch::BEFORE_MARK.lock() = Some(pause);
    let result = run(&[adder, trader], LIMIT_NS, || {
        let count = |count: &AtomicU32| count.load(Ordering::Acquire);
        if count(&SET).min(count(&REFUSED)) >= WANTED || count(&LEAKED) > 0 {
            STOP.store(true, Ordering::Release);
        }
        STOP.load(Ordering::Acquire)
    });
    *watch::BEFORE_MARK.lock() = None;
    let counts = counts.map(|count| count.load(Ordering::Acquire));
    result.map_err(|error| format!("{error}; set, refused, leaked: {counts:?}"))?;
    check!(counts[2] == 0, "set, refused, leaked: {counts:?}");
    nothing_left()?;
    data.check_clean()
}
