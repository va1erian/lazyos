//! A remount at a path while a non-root caller walks it. `/m` starts as a
//! stub filesystem the caller may read; inside one of its lookups (the table
//! free, as for any opted-in call) `/m` is unmounted and a ramfs whose root
//! is `0700` and another user's is mounted there. The walk began on the old
//! filesystem, so its answer must not come from the new one: the operation
//! restarts and the new root refuses the caller. Removing the layout check
//! (`Vfs::pin_in`, `Vfs::still_in`) makes these read or stat the other
//! user's file.

use core::sync::atomic::{AtomicBool, Ordering};

use super::*;

pub(super) static SWAP: Stall = Stall::new();
/// The table under test and the filesystem swapped in.
static SWAP_TO: YieldMutex<Option<(Arc<Vfs>, Arc<dyn Filesystem>)>> =
    YieldMutex::named("swap-to", None);
/// Swap on the lookup of the mount's root (`true`) or of `f` (`false`).
static ON_ROOT: AtomicBool = AtomicBool::new(false);
static SWAPPED: AtomicBool = AtomicBool::new(false);

const CALLER: Id = Id::new(1000, 1000);

fn swap(op: Op, rel: &str) {
    let wanted = if ON_ROOT.load(Ordering::Relaxed) {
        ""
    } else {
        "f"
    };
    if op != Op::Lookup || rel != wanted || SWAPPED.swap(true, Ordering::Relaxed) {
        return;
    }
    let Some((vfs, other)) = SWAP_TO.lock().clone() else {
        return;
    };
    let swapped =
        vfs.unmount("/m").is_ok() && vfs.mount("/m", other, MountFlags::default()).is_ok();
    if !swapped {
        SWAPPED.store(false, Ordering::Relaxed);
    }
}

/// The table, its `/m` the stub (`f` holds `X`, readable), and the ramfs to
/// swap in (root `0700` owned by uid 2000, `f` holds `Y`).
fn setup(on_root: bool) -> Result<Arc<Vfs>, String> {
    SWAP.reset();
    SWAPPED.store(false, Ordering::Relaxed);
    ON_ROOT.store(on_root, Ordering::Relaxed);
    let root = RamFs::new();
    root.mkdir("m", 0o755, ROOT).map_err(err)?;
    let stub = StallFs::new(&SWAP, true);
    stub.inner.create("f", 0o644, ROOT).map_err(err)?;
    stub.inner.write("f", 0, b"X").map_err(err)?;
    let other = RamFs::new();
    other.create("f", 0o644, ROOT).map_err(err)?;
    other.write("f", 0, b"Y").map_err(err)?;
    let private = SetAttr {
        mode: Some(0o700),
        uid: Some(2000),
        gid: Some(2000),
        ..SetAttr::default()
    };
    other.setattr("", &private).map_err(err)?;
    let vfs = Vfs::new();
    vfs.mount("/", Arc::new(root), MountFlags::default())
        .map_err(err)?;
    vfs.mount("/m", Arc::new(stub), MountFlags::default())
        .map_err(err)?;
    let vfs = Arc::new(vfs);
    *SWAP_TO.lock() = Some((Arc::clone(&vfs), Arc::new(other)));
    SWAP.act(swap);
    Ok(vfs)
}

fn teardown() {
    SWAP.reset();
    *SWAP_TO.lock() = None;
}

/// `read_file` checks `/m/f` on the stub; its lookup of `f` swaps the mount.
/// The read must not reach the private ramfs's `f`.
pub fn remount_during_read_walk() -> Result<(), String> {
    let vfs = setup(false)?;
    let read = vfs.read_file(CALLER, "/m/f");
    teardown();
    check!(
        SWAPPED.load(Ordering::Relaxed),
        "the mount was never swapped"
    );
    check!(
        read != Ok(b"Y".to_vec()),
        "a walk checked on the old mount read the new one's private file"
    );
    check!(
        read == Err(FsError::Access),
        "read after the swap: {read:?}"
    );
    Ok(())
}

/// `stat` walks `/m` on the stub; its lookup of the mount's root swaps the
/// mount, so the last component would be answered by the private ramfs.
pub fn remount_during_stat_walk() -> Result<(), String> {
    let vfs = setup(true)?;
    let stat = vfs.stat(CALLER, "/m/f");
    teardown();
    check!(
        SWAPPED.load(Ordering::Relaxed),
        "the mount was never swapped"
    );
    check!(
        stat.as_ref().map(|meta| meta.uid) != Ok(2000) && stat.is_err(),
        "stat answered across the swap: {stat:?}"
    );
    check!(
        stat == Err(FsError::Access),
        "stat after the swap: {stat:?}"
    );
    Ok(())
}
