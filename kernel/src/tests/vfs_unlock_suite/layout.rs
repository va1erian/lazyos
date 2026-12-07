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

pub(super) static AFTER: Stall = Stall::new();
/// The filesystem the Linux ABI table's `/m` becomes.
static ABI_SWAP_TO: YieldMutex<Option<Arc<dyn Filesystem>>> =
    YieldMutex::named("abi-swap-to", None);

/// On the first lookup in the old `/m`, mount the other filesystem there in
/// the Linux ABI table.
fn swap_abi(op: Op, _rel: &str) {
    if op != Op::Lookup || SWAPPED.swap(true, Ordering::Relaxed) {
        return;
    }
    let Some(other) = ABI_SWAP_TO.lock().clone() else {
        return;
    };
    let swapped = crate::fs::abi_table_for_test().is_some_and(|vfs| {
        vfs.unmount("/m").is_ok() && vfs.mount("/m", other, MountFlags::default()).is_ok()
    });
    if !swapped {
        SWAPPED.store(false, Ordering::Relaxed);
    }
}

/// An unlink through the Linux ABI table whose path is remounted (a FUSE
/// daemon registering again) while it decides whether the file is open:
/// it decided under the old instance's names lock, so it must not remove
/// the new instance's file, whose opens it never looked at. Without the
/// instance check in `Vfs::guarded_change` it does.
pub fn unlink_across_remount() -> Result<(), String> {
    SWAP.reset();
    AFTER.reset();
    SWAPPED.store(false, Ordering::Relaxed);
    let root = RamFs::new();
    root.mkdir("m", 0o755, ROOT).map_err(err)?;
    let old = StallFs::new(&SWAP, true);
    old.inner.create("f", 0o644, ROOT).map_err(err)?;
    let new = Arc::new(StallFs::new(&AFTER, true));
    new.inner.create("f", 0o644, ROOT).map_err(err)?;
    let vfs = Vfs::new();
    vfs.mount("/", Arc::new(root), MountFlags::default())
        .map_err(err)?;
    vfs.mount("/m", Arc::new(old), MountFlags::default())
        .map_err(err)?;
    *ABI_SWAP_TO.lock() = Some(Arc::clone(&new) as Arc<dyn Filesystem>);
    let previous = crate::fs::install_abi_for_test(vfs);
    SWAP.act(swap_abi);
    let unlinked = crate::fs::abi_unlink(ROOT, "/m/f");
    SWAP.reset();
    crate::fs::restore_abi_for_test(previous);
    *ABI_SWAP_TO.lock() = None;
    let kept = new.inner.lookup("f");
    let idle = new.names().is_some_and(|names| names.idle_for_test());
    AFTER.reset();
    check!(
        SWAPPED.load(Ordering::Relaxed),
        "the mount was never swapped"
    );
    check!(
        kept.is_ok(),
        "the unlink removed the new instance's file ({unlinked:?})"
    );
    check!(
        unlinked == Err(FsError::Io),
        "unlink across the remount: {unlinked:?}"
    );
    check!(idle, "the new instance's names lock is still held");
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
