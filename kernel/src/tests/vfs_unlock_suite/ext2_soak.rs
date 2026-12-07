//! A soak of the names lock and the checked open on a real ext2 volume,
//! through the Linux ABI as programs reach it, by unprivileged users.
//!
//! Three owners (uids 1000 to 1002) create files, rename them over three
//! shared names in a writable directory that is not sticky, and read and
//! open those names, while a fourth user (uid 2000) renames `0600` secrets
//! over the same names and unlinks them. An owner may find a name gone or
//! someone else's secret refused, but must never read a secret's bytes,
//! and nothing may fail with `Io` (no names hold is refused on one
//! volume). Afterwards the volume's names lock is idle and, once the
//! directory is emptied, every inode is free again: no orphan or hold is
//! left behind.

use core::sync::atomic::{AtomicUsize, Ordering};

use super::threads::{fail, finish_thread, nap_ns, run};
use super::*;
use crate::fs::ext2::Ext2;
use crate::fs::openfile::OpenFile;

const OWNERS: usize = 3;
const ROUNDS: usize = 60;
const SECRET: &[u8] = b"secret!!";

static NEXT: AtomicUsize = AtomicUsize::new(0);
static READS: AtomicUsize = AtomicUsize::new(0);

fn shared_name(round: usize, me: usize) -> String {
    format!("/slow/d/n{}", (round + me) % 3)
}

/// What an owner got from a shared name: never the secret's bytes, never
/// `Io`.
fn judge(what: &str, got: Result<Vec<u8>, FsError>) {
    match got {
        Ok(data) if data.starts_with(b"secret") => {
            fail(format!("{what} handed over a secret: {data:?}"));
        }
        Ok(_) => {
            READS.fetch_add(1, Ordering::Relaxed);
        }
        Err(FsError::Io) => fail(format!("{what}: Io")),
        Err(_) => {}
    }
}

fn open_and_read(id: Id, path: &str) -> Result<Vec<u8>, FsError> {
    let file = OpenFile::open_as(id, vfs::READ, None, path, true, false, false)?;
    let mut buf = [0u8; 16];
    let read = file.read_at(0, &mut buf).map(|n| buf[..n].to_vec());
    drop(file);
    read
}

fn owner(me: usize) {
    let id = Id::new(1000 + me as u32, 1000 + me as u32);
    let tag = format!("owner {me}");
    for round in 0..ROUNDS {
        let mine = format!("/slow/d/o{me}");
        let made = crate::fs::abi_create(id, &mine, 0o644)
            .and_then(|_| crate::fs::abi_write(id, &mine, 0, tag.as_bytes()));
        if let Err(error) = made {
            fail(format!("owner {me} create: {error:?}"));
            return;
        }
        let name = shared_name(round, me);
        if let Err(error) = crate::fs::abi_rename(id, &mine, &name) {
            fail(format!("owner {me} rename: {error:?}"));
            return;
        }
        judge("a read", crate::fs::abi_read(id, &name));
        judge("an open", open_and_read(id, &shared_name(round + 1, me)));
        if round % 4 == 3 {
            nap_ns(20_000);
        }
    }
}

fn thief() {
    let id = Id::new(2000, 2000);
    for round in 0..ROUNDS {
        let path = format!("/slow/d/t{}", round % 4);
        let made = crate::fs::abi_create(id, &path, 0o600)
            .and_then(|_| crate::fs::abi_write(id, &path, 0, SECRET));
        let renamed = made.and_then(|_| crate::fs::abi_rename(id, &path, &shared_name(round, 0)));
        if let Err(error) = renamed {
            fail(format!("the thief: {error:?}"));
            return;
        }
        if round % 3 == 2 {
            let _ = crate::fs::abi_unlink(id, &shared_name(round, 1));
        }
        if round % 2 == 1 {
            nap_ns(15_000);
        }
    }
}

extern "C" fn worker() -> ! {
    let me = NEXT.fetch_add(1, Ordering::Relaxed);
    if me < OWNERS {
        owner(me);
    } else {
        thief();
    }
    finish_thread()
}

/// Delete every name left in `d` (as root) and check nothing leaked.
fn settle(fs: &Ext2, free_before: u32) -> Result<(), String> {
    let idle = fs.names().is_some_and(|names| names.idle_for_test());
    check!(idle, "the volume's names lock is still held");
    for entry in Filesystem::readdir(fs, "d").map_err(err)? {
        check!(
            !entry.name.starts_with(crate::fs::hidden::PREFIX),
            "an unlinked file's hidden entry {} outlived its last close",
            entry.name
        );
        if entry.name != "." && entry.name != ".." {
            Filesystem::unlink(fs, &format!("d/{}", entry.name)).map_err(err)?;
        }
    }
    let free = fs.free_inodes().map_err(err)?;
    check!(
        free == free_before,
        "{free} inodes free after the soak, {free_before} before"
    );
    Ok(())
}

pub fn ext2_names_soak() -> Result<(), String> {
    NEXT.store(0, Ordering::Relaxed);
    READS.store(0, Ordering::Relaxed);
    let (fs, _, _) = crate::tests::ext2_suite::mounted_in(2, 1024, 512)?;
    fs.mkdir("d", 0o777, ROOT).map_err(err)?;
    let free_before = fs.free_inodes().map_err(err)?;
    let shared = table_with(Arc::clone(&fs) as Arc<dyn Filesystem>)?;
    let Ok(abi) = Arc::try_unwrap(shared) else {
        return Err(String::from("the table is shared"));
    };
    let previous = crate::fs::install_abi_for_test(abi);
    let workers = [worker as extern "C" fn() -> !; OWNERS + 1];
    let ran = run(&workers, 60_000_000_000, || true);
    crate::fs::restore_abi_for_test(previous);
    ran?;
    crate::trace::test!(
        "vfs_unlock_ext2_soak:INFO:reads={}",
        READS.load(Ordering::Relaxed)
    );
    check!(READS.load(Ordering::Relaxed) > 0, "no owner read anything");
    settle(&fs, free_before)
}
