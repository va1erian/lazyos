//! The mount table released across filesystem calls (`fs/vfs/table.rs`).
//!
//! A filesystem that stalls (a hung FUSE daemon, a stick mid-commit) used to
//! hold its mount table for as long as it stalled, and every file call on
//! every other mount waited with it. These tests mount a [`StallFs`], a ramfs
//! that can run a hook or park inside any call, next to plain ramfs mounts:
//!
//! * from inside a call, the table is free and another mount answers
//!   (single task, deterministic), and a filesystem that did not opt in is
//!   still called with the table held;
//! * with real kernel threads, a call parked in the stalled mount does not
//!   hold up a file call on another mount; the stalled mount can be
//!   unmounted while busy, the parked call finishes against it, and no pin
//!   is left behind (`threads.rs`);
//! * path walks race mounts and unmounts of the mount they walk into, and a
//!   soak runs many threads across mounts while one stalls and is unmounted
//!   and mounted again over and over, then checks for leaked pins, frames
//!   and stale cache entries (`threads.rs`).

mod cross;
mod layout;
mod names;
mod names_soak;
mod stale;
mod threads;
mod walk;

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use super::*;
use crate::arch::clock::monotonic_ns;
use crate::fs::ramfs::RamFs;
use crate::fs::vfs::{
    self, DirEntry, Filesystem, FsError, Id, Meta, MountFlags, NamesLock, NodeId, SetAttr, Vfs,
};
use crate::task::relax::YieldMutex;
use crate::task::wait::WaitQueue;
use crate::task::WaitKind;
use alloc::sync::Arc;

pub(super) const CASES: &[(&str, Test)] = &[
    (
        "vfs_unlock_call_runs_without_the_table",
        call_runs_without_the_table,
    ),
    (
        "vfs_unlock_unopted_fs_keeps_the_table",
        unopted_fs_keeps_the_table,
    ),
    ("vfs_unlock_unmount_while_pinned", unmount_while_pinned),
    (
        "vfs_unlock_parked_call_spares_other_mounts",
        threads::parked_call_spares_other_mounts,
    ),
    (
        "vfs_unlock_parked_call_held_table_before",
        threads::parked_call_held_table_when_not_opted_in,
    ),
    (
        "vfs_unlock_walk_races_mount_unmount",
        walk::walk_races_mount_unmount,
    ),
    (
        "vfs_unlock_other_table_change_leaves_no_stale_entry",
        cross::other_table_change_leaves_no_stale_entry,
    ),
    (
        "vfs_unlock_remount_during_read_walk",
        layout::remount_during_read_walk,
    ),
    (
        "vfs_unlock_remount_during_stat_walk",
        layout::remount_during_stat_walk,
    ),
    (
        "vfs_unlock_lookup_parked_across_mutation",
        stale::lookup_parked_across_mutation,
    ),
    (
        "vfs_unlock_lookup_straddles_mutation",
        stale::lookup_straddles_mutation,
    ),
    (
        "vfs_unlock_two_writers_one_file",
        stale::two_writers_one_file,
    ),
    (
        "vfs_unlock_rename_waits_for_checked_read",
        names::rename_waits_for_checked_read,
    ),
    (
        "vfs_unlock_unlink_waits_for_open",
        names::unlink_waits_for_open,
    ),
    ("vfs_unlock_names_lock_soak", names_soak::names_lock_soak),
    ("vfs_unlock_soak_stalled_mount", threads::soak_stalled_mount),
];

const ROOT: Id = Id::ROOT;

/// What a [`StallFs`] call does before it answers.
pub(super) struct Stall {
    /// Park inside every call until [`Stall::release`] (or this many ns).
    hold_ns: AtomicU64,
    /// Park this many ns inside every call (0: none).
    nap_ns: AtomicU64,
    /// Run [`Stall::hook`] inside every call.
    hook: AtomicBool,
    /// Calls inside right now, and calls made in all.
    inside: AtomicUsize,
    calls: AtomicUsize,
    /// What the hook saw: the table free, and the other mount answering.
    pub(super) saw_free: AtomicUsize,
    pub(super) saw_held: AtomicUsize,
    pub(super) other_ok: AtomicUsize,
    /// A test's own action, run inside a call (lookups: after reading).
    action: YieldMutex<Option<fn(Op, &str)>>,
    /// How many more calls the hold parks (`usize::MAX`: every one).
    holds_left: AtomicUsize,
    queue: WaitQueue,
}

/// Which call a [`Stall`] action runs in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Op {
    Lookup,
    Truncate,
    Other,
}

impl Stall {
    const fn new() -> Stall {
        Stall {
            hold_ns: AtomicU64::new(0),
            nap_ns: AtomicU64::new(0),
            hook: AtomicBool::new(false),
            inside: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
            saw_free: AtomicUsize::new(0),
            saw_held: AtomicUsize::new(0),
            other_ok: AtomicUsize::new(0),
            action: YieldMutex::named("stall-action", None),
            holds_left: AtomicUsize::new(usize::MAX),
            queue: WaitQueue::new(WaitKind::Sleep),
        }
    }

    pub(super) fn reset(&self) {
        for counter in [
            &self.inside,
            &self.calls,
            &self.saw_free,
            &self.saw_held,
            &self.other_ok,
        ] {
            counter.store(0, Ordering::Relaxed);
        }
        self.hold_ns.store(0, Ordering::Relaxed);
        self.nap_ns.store(0, Ordering::Relaxed);
        self.hook.store(false, Ordering::Relaxed);
        self.holds_left.store(usize::MAX, Ordering::Relaxed);
        *self.action.lock() = None;
    }

    /// Run `action` inside every call from now on.
    pub(super) fn act(&self, action: fn(Op, &str)) {
        *self.action.lock() = Some(action);
    }

    /// Park only the next `calls` calls in the hold.
    pub(super) fn hold_calls(&self, ns: u64, calls: usize) {
        self.holds_left.store(calls, Ordering::Relaxed);
        self.hold(ns);
    }

    pub(super) fn hold(&self, ns: u64) {
        self.hold_ns.store(ns, Ordering::Release);
    }

    /// Stop parking anybody: no hold, no nap.
    pub(super) fn drain(&self) {
        self.nap_ns.store(0, Ordering::Relaxed);
        self.release();
    }

    pub(super) fn release(&self) {
        self.hold_ns.store(0, Ordering::Release);
        self.queue.notify_all();
    }

    pub(super) fn nap(&self, ns: u64) {
        self.nap_ns.store(ns, Ordering::Relaxed);
    }

    pub(super) fn inside(&self) -> usize {
        self.inside.load(Ordering::Acquire)
    }

    pub(super) fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }
}

/// The table the hook re-enters, and the mount it uses there.
static HOOK_TABLE: spin::Mutex<Option<Arc<Vfs>>> = spin::Mutex::new(None);

/// A ramfs whose every call first goes through [`StallFs::enter`].
pub(super) struct StallFs {
    pub(super) inner: RamFs,
    stall: &'static Stall,
    unlocked: bool,
    names: NamesLock,
}

impl StallFs {
    pub(super) fn new(stall: &'static Stall, unlocked: bool) -> StallFs {
        StallFs {
            inner: RamFs::new(),
            stall,
            unlocked,
            names: NamesLock::new(),
        }
    }

    fn enter(&self) {
        self.enter_as(Op::Other, "");
    }

    fn enter_as(&self, op: Op, path: &str) {
        let stall = self.stall;
        stall.calls.fetch_add(1, Ordering::Relaxed);
        stall.inside.fetch_add(1, Ordering::AcqRel);
        if stall.hook.load(Ordering::Relaxed) {
            run_hook(stall);
        }
        let action = *stall.action.lock();
        if let Some(action) = action {
            action(op, path);
        }
        let hold = stall.hold_ns.load(Ordering::Acquire);
        let held = hold != 0
            && stall
                .holds_left
                .fetch_update(Ordering::AcqRel, Ordering::Acquire, |left| match left {
                    0 => None,
                    usize::MAX => Some(left),
                    left => Some(left - 1),
                })
                .is_ok();
        if held {
            let deadline = monotonic_ns() + hold;
            while stall.hold_ns.load(Ordering::Acquire) != 0 && monotonic_ns() < deadline {
                stall.queue.wait_ns(task::current(), Some(deadline));
            }
        }
        let nap = stall.nap_ns.load(Ordering::Relaxed);
        if nap != 0 {
            stall
                .queue
                .wait_ns(task::current(), Some(monotonic_ns() + nap));
        }
        stall.inside.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Inside a call: is the hook's table free, and does its `/tmp` answer?
/// Only re-entered when free (re-entering a held table would hang).
fn run_hook(stall: &Stall) {
    let Some(vfs) = HOOK_TABLE.lock().clone() else {
        return;
    };
    if vfs.table_locked_for_test() {
        stall.saw_held.fetch_add(1, Ordering::Relaxed);
        return;
    }
    stall.saw_free.fetch_add(1, Ordering::Relaxed);
    let name = alloc::format!("/tmp/hook{}", stall.calls());
    let ok = vfs.create(ROOT, &name, 0o644).is_ok()
        && vfs.write(ROOT, &name, 0, b"hook") == Ok(4)
        && vfs.read_file(ROOT, &name).as_deref() == Ok(b"hook".as_slice())
        && vfs.unlink(ROOT, &name).is_ok();
    if ok {
        stall.other_ok.fetch_add(1, Ordering::Relaxed);
    }
}

impl Filesystem for StallFs {
    fn name(&self) -> &'static str {
        "stall"
    }
    fn calls_unlocked(&self) -> bool {
        self.unlocked
    }
    fn names(&self) -> Option<&NamesLock> {
        Some(&self.names)
    }
    /// Reads first, then parks: the answer is already old when it arrives,
    /// as a daemon's reply can be (`cross.rs`).
    fn lookup(&self, path: &str) -> Result<Meta, FsError> {
        let answer = self.inner.lookup(path);
        self.enter_as(Op::Lookup, path);
        answer
    }
    fn read(&self, path: &str, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        self.enter();
        self.inner.read(path, offset, buf)
    }
    fn write(&self, path: &str, offset: u64, data: &[u8]) -> Result<usize, FsError> {
        self.enter();
        self.inner.write(path, offset, data)
    }
    fn truncate(&self, path: &str, size: u64) -> Result<(), FsError> {
        self.enter_as(Op::Truncate, path);
        self.inner.truncate(path, size)
    }
    fn setattr(&self, path: &str, attr: &SetAttr) -> Result<Meta, FsError> {
        self.enter();
        self.inner.setattr(path, attr)
    }
    fn create(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError> {
        self.enter();
        self.inner.create(path, mode, owner)
    }
    fn mkdir(&self, path: &str, mode: u16, owner: Id) -> Result<Meta, FsError> {
        self.enter();
        self.inner.mkdir(path, mode, owner)
    }
    fn unlink(&self, path: &str) -> Result<(), FsError> {
        self.enter();
        self.inner.unlink(path)
    }
    fn rmdir(&self, path: &str) -> Result<(), FsError> {
        self.enter();
        self.inner.rmdir(path)
    }
    fn rename(&self, from: &str, to: &str) -> Result<(), FsError> {
        self.enter();
        self.inner.rename(from, to)
    }
    fn readdir(&self, path: &str) -> Result<Vec<DirEntry>, FsError> {
        self.enter();
        self.inner.readdir(path)
    }
    fn open_node(&self, path: &str) -> Result<Option<NodeId>, FsError> {
        self.enter();
        self.inner.open_node(path)
    }
    fn read_node(&self, node: NodeId, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        self.inner.read_node(node, offset, buf)
    }
    fn stat_node(&self, node: NodeId) -> Result<Meta, FsError> {
        self.inner.stat_node(node)
    }
}

/// A table with a ramfs at `/` (holding `slow`), one at `/tmp`, and `fs`
/// at `/slow`.
pub(super) fn table_with(fs: Arc<dyn Filesystem>) -> Result<Arc<Vfs>, String> {
    let root = RamFs::new();
    root.mkdir("slow", 0o755, ROOT).map_err(err)?;
    root.mkdir("tmp", 0o1777, ROOT).map_err(err)?;
    let vfs = Vfs::new();
    vfs.mount("/", Arc::new(root), MountFlags::default())
        .map_err(err)?;
    vfs.mount("/tmp", Arc::new(RamFs::new()), MountFlags::default())
        .map_err(err)?;
    vfs.mount("/slow", fs, MountFlags::default()).map_err(err)?;
    Ok(Arc::new(vfs))
}

pub(super) fn err(error: FsError) -> String {
    format!("{} ({error:?})", error.message())
}

static HOOKED: Stall = Stall::new();

/// Every stall of the suite, for a timed-out run to free.
pub(super) static STALLS: [&Stall; 7] = [
    &HOOKED,
    &threads::STALL,
    &threads::WSTALL,
    &cross::CROSS,
    &layout::SWAP,
    &stale::STALE,
    &names::NAMES,
];

/// Run `body` with the hook installed over a fresh table whose `/slow` is a
/// [`StallFs`] on [`HOOKED`] (`unlocked` as given).
fn with_hook(unlocked: bool, body: impl FnOnce(&Vfs) -> Result<(), String>) -> Result<(), String> {
    HOOKED.reset();
    let vfs = table_with(Arc::new(StallFs::new(&HOOKED, unlocked)))?;
    vfs.create(ROOT, "/slow/f", 0o644).map_err(err)?;
    *HOOK_TABLE.lock() = Some(Arc::clone(&vfs));
    HOOKED.calls.store(0, Ordering::Relaxed);
    HOOKED.hook.store(true, Ordering::Relaxed);
    let result = body(&vfs);
    HOOKED.reset();
    *HOOK_TABLE.lock() = None;
    result
}

/// Every operation on an opted-in filesystem runs with its table free: the
/// call itself can use another mount of the same table (a daemon that
/// touched the VFS while serving used to wait for itself until its deadline).
fn call_runs_without_the_table() -> Result<(), String> {
    with_hook(true, |vfs| {
        let in_flight = vfs::calls_in_flight();
        vfs.write(ROOT, "/slow/f", 0, b"data").map_err(err)?;
        let back = vfs.read_file(ROOT, "/slow/f").map_err(err)?;
        check!(back == b"data", "read back {back:?}");
        vfs.mkdir(ROOT, "/slow/d", 0o755).map_err(err)?;
        vfs.rename(ROOT, "/slow/f", "/slow/d/g").map_err(err)?;
        vfs.readdir(ROOT, "/slow/d").map_err(err)?;
        vfs.statfs(ROOT, "/slow").ok();
        vfs.open_node(ROOT, "/slow/d/g", vfs::READ).map_err(err)?;
        vfs.unlink(ROOT, "/slow/d/g").map_err(err)?;
        vfs.rmdir(ROOT, "/slow/d").map_err(err)?;
        let calls = HOOKED.calls();
        let free = HOOKED.saw_free.load(Ordering::Relaxed);
        let held = HOOKED.saw_held.load(Ordering::Relaxed);
        let other = HOOKED.other_ok.load(Ordering::Relaxed);
        check!(calls > 8, "only {calls} calls reached the filesystem");
        check!(held == 0, "{held} of {calls} calls ran with the table held");
        check!(free == calls, "{free} of {calls} calls saw the table free");
        check!(other == calls, "/tmp answered {other} of {calls} times");
        check!(
            vfs::calls_in_flight() == in_flight,
            "calls in flight {} after, {in_flight} before",
            vfs::calls_in_flight()
        );
        Ok(())
    })
}

/// A filesystem that did not opt in is still called with its table held
/// (the overlay's copy-up relies on it), and the caches stay right.
fn unopted_fs_keeps_the_table() -> Result<(), String> {
    with_hook(false, |vfs| {
        vfs.write(ROOT, "/slow/f", 0, b"abc").map_err(err)?;
        let size = vfs.stat(ROOT, "/slow/f").map_err(err)?.size;
        check!(size == 3, "cached size {size}");
        let calls = HOOKED.calls();
        let free = HOOKED.saw_free.load(Ordering::Relaxed);
        check!(
            free == 0,
            "{free} of {calls} unopted calls ran without the table"
        );
        check!(calls > 0, "no call reached the filesystem");
        Ok(())
    })
}

/// A pinned filesystem outlives its unmount: a node opened before goes on
/// working, the table forgets the path at once, and the filesystem is freed
/// with its last pin.
fn unmount_while_pinned() -> Result<(), String> {
    static QUIET: Stall = Stall::new();
    QUIET.reset();
    let fs = Arc::new(StallFs::new(&QUIET, true));
    let as_dyn: Arc<dyn Filesystem> = fs.clone();
    let vfs = table_with(as_dyn)?;
    vfs.create(ROOT, "/slow/f", 0o644).map_err(err)?;
    vfs.write(ROOT, "/slow/f", 0, b"kept").map_err(err)?;
    let node = vfs
        .open_node(ROOT, "/slow/f", vfs::READ)
        .map_err(err)?
        .ok_or("ramfs has nodes")?;
    let target = vfs.flush_target(ROOT, "/slow/f", false).map_err(err)?;
    vfs.unmount("/slow").map_err(err)?;
    check!(
        vfs.stat(ROOT, "/slow/f") == Err(FsError::NotFound),
        "the unmounted path still resolves"
    );
    let mut buf = [0u8; 4];
    check!(
        node.read(0, &mut buf) == Ok(4) && &buf == b"kept",
        "node read"
    );
    check!(target.run().is_ok(), "a pinned flush after unmount");
    check!(
        Arc::strong_count(&fs) == 2,
        "pins: {}",
        Arc::strong_count(&fs)
    );
    drop(node);
    check!(
        Arc::strong_count(&fs) == 1,
        "the filesystem outlived its last pin: {}",
        Arc::strong_count(&fs)
    );
    Ok(())
}
