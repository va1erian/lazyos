//! One filesystem in two tables, as every volume is in the native and the
//! Linux ABI table: a lookup parked in it through one table while the file
//! changes through the other must not leave the old answer cached.

use core::sync::atomic::{AtomicU8, Ordering};

use super::threads::{finish_thread, run};
use super::*;

pub(super) static CROSS: Stall = Stall::new();
/// The table the parked lookup goes through.
static B: spin::Mutex<Option<Arc<Vfs>>> = spin::Mutex::new(None);
/// What the parked lookup answered: 0 nothing yet, 1 the file, 2 not found,
/// 3 anything else.
static SAW: AtomicU8 = AtomicU8::new(0);

extern "C" fn stat_through_b() -> ! {
    let vfs = B.lock().clone().expect("table B");
    let saw = match vfs.stat(ROOT, "/slow/f") {
        Ok(_) => 1,
        Err(FsError::NotFound) => 2,
        Err(_) => 3,
    };
    SAW.store(saw, Ordering::Release);
    finish_thread()
}

/// Table B's lookup of `/slow/f` parks inside the filesystem; meanwhile the
/// file goes away and B is told, as `fs::coherence` tells the other table
/// after a mutation (`Vfs::invalidate`). The lookup then returns what it read
/// before; B must not cache it, so its next stat answers not found.
pub fn other_table_change_leaves_no_stale_entry() -> Result<(), String> {
    CROSS.reset();
    SAW.store(0, Ordering::Relaxed);
    let fs = Arc::new(StallFs::new(&CROSS, true));
    let a = table_with(Arc::clone(&fs) as Arc<dyn Filesystem>)?;
    let b = table_with(Arc::clone(&fs) as Arc<dyn Filesystem>)?;
    a.create(ROOT, "/slow/f", 0o644).map_err(err)?;
    // B knows the mount's root already, so its walk parks at `f`.
    b.stat(ROOT, "/slow").map_err(err)?;
    CROSS.hold(3_000_000_000);
    *B.lock() = Some(Arc::clone(&b));
    let mut changed = false;
    let result = run(&[stat_through_b], 4_000_000_000, || {
        if !changed && CROSS.inside() == 1 {
            // The change itself, made behind both tables (A's own call would
            // park in the held filesystem too), then what coherence does.
            let gone = fs.inner.unlink("f");
            a.invalidate("/slow/f");
            b.invalidate("/slow/f");
            if gone.is_err() {
                return true;
            }
            CROSS.release();
            changed = true;
        }
        changed
    });
    *B.lock() = None;
    result?;
    check!(changed, "the change never happened");
    check!(
        SAW.load(Ordering::Acquire) == 1,
        "the parked lookup answered {} (expected the old file)",
        SAW.load(Ordering::Acquire)
    );
    check!(
        b.stat(ROOT, "/slow/f") == Err(FsError::NotFound),
        "table B cached the file its lookup read before the change"
    );
    check!(
        a.stat(ROOT, "/slow/f") == Err(FsError::NotFound),
        "table A still finds the file"
    );
    Ok(())
}
