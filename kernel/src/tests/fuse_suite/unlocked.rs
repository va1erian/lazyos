//! A request waits for its daemon with both mount tables free
//! (`fs/vfs/table.rs`): a hung daemon stalls its own mount only. Before, the
//! requester held its table across the wait, so every other file call in the
//! system queued behind a daemon, and a daemon that touched the VFS while
//! serving waited for itself until the deadline.

use core::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::fs::{self as vfsapi};

static FREE: AtomicUsize = AtomicUsize::new(0);
static HELD: AtomicUsize = AtomicUsize::new(0);
static OTHER_OK: AtomicUsize = AtomicUsize::new(0);

/// The fake daemon, first using the VFS (another mount, both tables) as a
/// real daemon may, when the tables are free.
fn reentrant(index: usize) {
    if !vfsapi::tables_free_for_test() {
        HELD.fetch_add(1, Ordering::Relaxed);
    } else {
        FREE.fetch_add(1, Ordering::Relaxed);
        let native = vfsapi::vfs_stat(Id::ROOT, "/mnt").is_ok();
        let abi = vfsapi::abi_readdir(Id::ROOT, "/").is_ok();
        if native && abi {
            OTHER_OK.fetch_add(1, Ordering::Relaxed);
        }
    }
    serve(index);
}

pub fn daemon_served_with_tables_free() -> Result<(), String> {
    run(Mode::Normal, |_| {
        for counter in [&FREE, &HELD, &OTHER_OK] {
            counter.store(0, Ordering::Relaxed);
        }
        test_hook::set_server(Some(reentrant));
        vfsapi::abi_create(Id::ROOT, "/mnt/t/f", 0o644).map_err(|e| format!("create: {e:?}"))?;
        check!(
            vfsapi::abi_write(Id::ROOT, "/mnt/t/f", 0, b"abc") == Ok(3),
            "write"
        );
        let back = vfsapi::abi_read(Id::ROOT, "/mnt/t/f").map_err(|e| format!("read: {e:?}"))?;
        check!(back == b"abc", "read back {back:?}");
        vfsapi::vfs_readdir(Id::ROOT, "/mnt/t").map_err(|e| format!("readdir: {e:?}"))?;
        vfsapi::vfs_stat(Id::ROOT, "/mnt/t/f").map_err(|e| format!("stat: {e:?}"))?;
        let (free, held, other) = (
            FREE.load(Ordering::Relaxed),
            HELD.load(Ordering::Relaxed),
            OTHER_OK.load(Ordering::Relaxed),
        );
        check!(held == 0, "{held} requests were served with a table held");
        check!(free > 0, "no request reached the daemon");
        check!(
            other == free,
            "the VFS answered the daemon {other} of {free} times"
        );
        Ok(())
    })
}
