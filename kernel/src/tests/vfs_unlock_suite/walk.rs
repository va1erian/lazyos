//! Path walks racing mounts and unmounts of the mount they walk into
//! (the harness and statics are `threads.rs`'s).

use core::sync::atomic::Ordering;

use super::threads::{
    churn_m, fail, finish_thread, in_flight_settles, nap_ns, run, table, CHURN, NEXT, SLOW, STALL,
    TABLE,
};
use super::*;

/// Walk `/m/a/...` over and over while `/m` is mounted and unmounted: the
/// root's `/m/a/b` says `R`, the mounted one's says `SS`. Every answer must be
/// one of the two (or a name that is not there right now), and once it is
/// over, the caches agree with the root.
extern "C" fn walker() -> ! {
    let me = NEXT.fetch_add(1, Ordering::Relaxed);
    let vfs = table();
    let mut round = 0u32;
    while CHURN.load(Ordering::Acquire) > 0 || round < 50 {
        round += 1;
        match vfs.read_file(ROOT, "/m/a/b") {
            Ok(data) if data == b"R" || data == b"SS" => {}
            Ok(data) => fail(format!("walker {me}: /m/a/b read {data:?}")),
            Err(FsError::NotFound) => {}
            Err(error) => fail(format!("walker {me}: read: {error:?}")),
        }
        let name = format!("/m/a/w{me}");
        match vfs.create(ROOT, &name, 0o644) {
            Ok(_) | Err(FsError::Exists) | Err(FsError::NotFound) => {}
            Err(error) => fail(format!("walker {me}: create: {error:?}")),
        }
        match vfs.unlink(ROOT, &name) {
            Ok(()) | Err(FsError::NotFound) => {}
            Err(error) => fail(format!("walker {me}: unlink: {error:?}")),
        }
        if let Ok(meta) = vfs.stat(ROOT, "/m/a/b") {
            if meta.size != 1 && meta.size != 2 {
                fail(format!("walker {me}: /m/a/b size {}", meta.size));
            }
        }
        // Threads switch only where they park; with `/m` unmounted nothing
        // here does, and the churner would never run again.
        nap_ns(10_000);
    }
    drop(vfs);
    finish_thread()
}

/// A file `rel` holding `body` on `fs`, its directories made.
fn plant(fs: &dyn Filesystem, dirs: &[&str], rel: &str, body: &[u8]) -> Result<(), String> {
    for dir in dirs {
        fs.mkdir(dir, 0o777, ROOT).map_err(err)?;
    }
    fs.create(rel, 0o666, ROOT).map_err(err)?;
    fs.write(rel, 0, body).map_err(err)?;
    Ok(())
}

pub fn walk_races_mount_unmount() -> Result<(), String> {
    STALL.reset();
    let before = vfs::calls_in_flight();
    let root = Arc::new(RamFs::new());
    plant(&*root, &["m", "m/a"], "m/a/b", b"R")?;
    let mounted = Arc::new(StallFs::new(&STALL, true));
    plant(&*mounted, &["a"], "a/b", b"SS")?;
    let vfs = Vfs::new();
    vfs.mount("/", root.clone(), MountFlags::default())
        .map_err(err)?;
    vfs.mount("/m", mounted.clone(), MountFlags::default())
        .map_err(err)?;
    *TABLE.lock() = Some(Arc::new(vfs));
    *SLOW.lock() = Some(mounted.clone() as Arc<dyn Filesystem>);
    STALL.nap(20_000);
    CHURN.store(150, Ordering::Release);
    let result = run(&[walker, walker, churn_m], 20_000_000_000, || true);
    let vfs = TABLE.lock().take().expect("the table");
    *SLOW.lock() = None;
    result?;
    STALL.nap(0);
    // The churner ends mounted: the caches as the race left them must answer
    // for the mounted tree (an entry of the root's cached under it would show
    // its 1 byte; `unmount` below clears everything, so check before it).
    for path in ["/m/a", "/m/a/b"] {
        let seen = vfs.stat(ROOT, path).map_err(err)?;
        let direct = mounted.lookup(&path[3..]).map_err(err)?;
        check!(
            seen.ino == direct.ino && seen.size == direct.size,
            "{path}: cached ino {} size {}, mounted has ino {} size {}",
            seen.ino,
            seen.size,
            direct.ino,
            direct.size
        );
    }
    // Take it away and the root must answer, from a cache that kept nothing
    // of the mounted tree.
    vfs.unmount("/m").map_err(err)?;
    let meta = vfs.stat(ROOT, "/m/a/b").map_err(err)?;
    let direct = root.lookup("m/a/b").map_err(err)?;
    check!(
        meta.ino == direct.ino,
        "a stale inode {} (root's is {})",
        meta.ino,
        direct.ino
    );
    let data = vfs.read_file(ROOT, "/m/a/b").map_err(err)?;
    check!(data == b"R", "after the race /m/a/b reads {data:?}");
    check!(
        STALL.calls() > 100,
        "the mounted tree was walked {} times",
        STALL.calls()
    );
    in_flight_settles(before)?;
    check!(
        Arc::strong_count(&mounted) == 1,
        "pins left on the churned filesystem: {}",
        Arc::strong_count(&mounted) - 1
    );
    Ok(())
}

/// A walk answered from the caches alone (`vfs/walkcache.rs`) judges as the
/// uncached one: an ancestor the caller may not search refuses, a file as an
/// ancestor is no directory, and the final mask is checked, on the first
/// walk (filled by root) and on every cached one after it.
pub fn cached_walk_judges() -> Result<(), String> {
    const OTHER: Id = Id::new(2000, 2000);
    let root = RamFs::new();
    root.mkdir("locked", 0o700, ROOT).map_err(err)?;
    root.create("locked/f", 0o644, ROOT).map_err(err)?;
    root.create("plain", 0o644, ROOT).map_err(err)?;
    let vfs = Vfs::new();
    vfs.mount("/", Arc::new(root), MountFlags::default())
        .map_err(err)?;
    for pass in 0..3 {
        let before = vfs::CACHED_WALKS.load(Ordering::Relaxed);
        let own = vfs.stat(ROOT, "/locked/f");
        check!(own.is_ok(), "pass {pass}: root's stat: {own:?}");
        let other = vfs.stat(OTHER, "/locked/f");
        check!(other == Err(FsError::Access), "pass {pass}: {other:?}");
        let through = vfs.stat(ROOT, "/plain/x");
        check!(through == Err(FsError::NotDir), "pass {pass}: {through:?}");
        let write = vfs.check(OTHER, "/plain", vfs::WRITE);
        check!(write == Err(FsError::Access), "pass {pass}: {write:?}");
        let read = vfs.check(OTHER, "/plain", vfs::READ);
        check!(read.is_ok(), "pass {pass}: read: {read:?}");
        // Pass 0 filled the caches: every walk after it is answered there.
        let answered = vfs::CACHED_WALKS.load(Ordering::Relaxed) - before;
        check!(
            pass == 0 || answered >= 5,
            "pass {pass}: {answered} of 5 walks answered from the caches"
        );
    }
    Ok(())
}

/// A rename over a cached destination drops the destination's entry: it is
/// settled through the source's pin (`Table::same`), whose relative path is
/// the source's, so a same-depth destination must not borrow it.
pub fn rename_drops_cached_destination() -> Result<(), String> {
    let root = RamFs::new();
    root.mkdir("d", 0o755, ROOT).map_err(err)?;
    let vfs = Vfs::new();
    vfs.mount("/", Arc::new(root), MountFlags::default())
        .map_err(err)?;
    for (name, data) in [("/d/old", &b"old"[..]), ("/d/new", &b"replacement"[..])] {
        vfs.create(ROOT, name, 0o644).map_err(err)?;
        vfs.write(ROOT, name, 0, data).map_err(err)?;
    }
    let before = vfs.stat(ROOT, "/d/old").map_err(err)?.size;
    check!(before == 3, "/d/old is {before} bytes");
    vfs.rename(ROOT, "/d/new", "/d/old").map_err(err)?;
    let after = vfs.stat(ROOT, "/d/old").map_err(err)?.size;
    check!(after == 11, "renamed-over /d/old still stats {after} bytes");
    let bytes = vfs.read_file(ROOT, "/d/old").map_err(err)?;
    check!(bytes == b"replacement", "/d/old reads {bytes:?}");
    Ok(())
}
