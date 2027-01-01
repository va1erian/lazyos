//! Files with two names, and filesystems that go.

use core::sync::atomic::{AtomicU32, Ordering};

use super::*;
use crate::fs::ramfs::RamFs;
use crate::fs::watch::{
    ACCESS, ATTRIB, CLOSE_NOWRITE, CLOSE_WRITE, CREATE, DELETE, DELETE_SELF, IGNORED, MODIFY,
    MOVED_FROM, MOVED_TO, MOVE_SELF, OPEN, UNMOUNT,
};

/// A file with two names is told in the directory it was opened in, whichever
/// name was open first, and to the watches on it.
pub fn other_names() -> Result<(), String> {
    on_both(|dir| {
        let at = |name: &str| format!("{dir}/{name}");
        mkdir(&at("a"))?;
        mkdir(&at("b"))?;
        put(&at("a/one"), b"1234")?;
        check!(two(SYS_LINK, &at("a/one"), &at("b/two")) == 0, "link");
        let holder = open(&at("a/one"), O_RDONLY);
        let fd = watcher()?;
        let (a, b) = (
            mark(fd, &at("a"), watch::ALL)?,
            mark(fd, &at("b"), watch::ALL)?,
        );
        let file = open(&at("b/two"), O_RDWR);
        check!(read(file, 2).is_ok(), "read");
        check!(write(file, b"x") == 1, "write");
        expect(
            fd,
            "the second name",
            &[(b, OPEN, "two"), (b, ACCESS, "two"), (b, MODIFY, "two")],
        )?;
        // A watch on either name hears of it.
        let marks = [
            mark(fd, &at("a/one"), MODIFY)?,
            mark(fd, &at("b/two"), MODIFY)?,
        ];
        check!(write(file, b"x") == 1, "write");
        expect(
            fd,
            "both names",
            &[
                (b, MODIFY, "two"),
                (marks[0], MODIFY, ""),
                (marks[1], MODIFY, ""),
            ],
        )?;
        check!(syscall(SYS_FCHMOD, file, 0o640, 0, 0) == 0, "fchmod");
        expect(fd, "fchmod", &[(b, ATTRIB, "two")])?;
        for mark in marks {
            check!(syscall(SYS_REMOVE, fd, mark as u64, 0, 0) == 0, "remove");
        }
        // It follows its name, and is silent once that is gone.
        check!(two(SYS_RENAME, &at("b"), &at("c")) == 0, "rename");
        check!(two(SYS_RENAME, &at("c/two"), &at("c/three")) == 0, "rename");
        told(fd)?;
        check!(write(file, b"x") == 1, "write");
        expect(fd, "renamed", &[(b, MODIFY, "three")])?;
        unlink(&at("c/three"))?;
        told(fd)?;
        let one = mark(fd, &at("a/one"), CHANGES)?;
        check!(write(file, b"x") == 1, "write");
        expect(fd, "removed", &[(one, MODIFY, "")])?;
        close(file);
        close(holder);
        expect(fd, "the first name", &[(a, CLOSE_NOWRITE, "one")])?;
        // Opened by the second name alone, after the first went.
        check!(two(SYS_LINK, &at("a/one"), &at("c/two")) == 0, "link");
        let file = open(&at("a/one"), O_RDWR);
        unlink(&at("a/one"))?;
        told(fd)?;
        let again = open(&at("c/two"), O_RDWR);
        expect(fd, "the name left", &[(b, OPEN, "two")])?;
        close(file);
        expect(fd, "the one that went", &[])?;
        close(again);
        expect(fd, "the name left", &[(b, CLOSE_WRITE, "two")])?;
        close(fd);
        Ok(())
    })
}

const POINT: &str = "/tmp/w/mounted";

fn mount_there() -> Result<(), String> {
    watch::mount_for_test(POINT, alloc::sync::Arc::new(RamFs::new())).map_err(fs_error)?;
    put(&format!("{POINT}/file"), b"")
}

fn unmount_there() -> Result<(), String> {
    watch::unmount_for_test(POINT).map_err(fs_error)?;
    watch::ended_for_test(POINT);
    Ok(())
}

/// Every watch in the filesystem ends, and none beside it.
pub fn unmount() -> Result<(), String> {
    // More than one step of the work.
    const FILES: usize = 200;
    const BESIDE: &str = "/tmp/w/mounted-not";
    let data = Data::new(0)?;
    for dir in ["/tmp/w", POINT, BESIDE] {
        mkdir(dir)?;
    }
    mount_there()?;
    let fd = watcher()?;
    let beside = mark(fd, BESIDE, CREATE)?;
    let above = mark(fd, "/tmp/w", CREATE)?;
    let mut inside = Vec::new();
    inside.push(mark(fd, POINT, MODIFY)?);
    for file in 0..FILES {
        let path = format!("{POINT}/{file}");
        put(&path, b"")?;
        inside.push(mark(fd, &path, MODIFY)?);
    }
    unmount_there()?;
    let got = told(fd)?;
    check!(got.len() == 2 * inside.len(), "{} events", got.len());
    for watch in inside {
        let mine = got.iter().filter(|event| event.0 == watch);
        let mine: Vec<u32> = mine.map(|event| event.1).collect();
        check!(mine == [UNMOUNT, IGNORED], "{watch}: {mine:x?}");
    }
    put(&format!("{BESIDE}/a"), b"")?;
    put("/tmp/w/b", b"")?;
    let want = [(beside, CREATE, "a"), (above, CREATE, "b")];
    expect(fd, "outside", &want)?;
    close(fd);
    nothing_left()?;
    data.check_clean()
}

/// How often [`swap`] did what it is for.
static SWAPPED: AtomicU32 = AtomicU32::new(0);

/// Another filesystem in the place of the one that is mounted.
fn swap() {
    if unmount_there().and_then(|()| mount_there()).is_ok() {
        SWAPPED.fetch_add(1, Ordering::AcqRel);
    }
}

/// An unmount, and another filesystem in its place, between the look at a file
/// and the mark leave no watch on the other's file of that name.
pub fn unmount_during_add() -> Result<(), String> {
    let data = Data::new(0)?;
    mkdir("/tmp/w")?;
    mkdir(POINT)?;
    mount_there()?;
    let path = format!("{POINT}/file");
    let fd = watcher()?;
    SWAPPED.store(0, Ordering::Release);
    *watch::BEFORE_MARK.lock() = Some(swap);
    let got = add(fd, &path, MODIFY);
    *watch::BEFORE_MARK.lock() = None;
    check!(SWAPPED.load(Ordering::Acquire) == 1, "no other filesystem");
    check!(got == errno(ENOENT), "the add gave {got:#x}");
    check!(path_call(SYS_TRUNCATE, &path, 1) == 0, "truncate");
    expect(fd, "the other file", &[])?;
    // It can be watched as any other.
    let wd = mark(fd, &path, MODIFY)?;
    check!(path_call(SYS_TRUNCATE, &path, 2) == 0, "truncate");
    expect(fd, "watched", &[(wd, MODIFY, "")])?;
    // A watch that was there is told of the unmount, though an add met it.
    *watch::BEFORE_MARK.lock() = Some(|| {
        if watch::unmount_for_test(POINT).is_ok() {
            SWAPPED.fetch_add(1, Ordering::AcqRel);
        }
    });
    let got = add(fd, &path, ATTRIB | MASK_ADD);
    *watch::BEFORE_MARK.lock() = None;
    check!(SWAPPED.load(Ordering::Acquire) == 2, "still mounted");
    check!(got == errno(ENOENT), "the second add gave {got:#x}");
    watch::ended_for_test(POINT);
    expect(fd, "the end", &[(wd, UNMOUNT, ""), (wd, IGNORED, "")])?;
    close(fd);
    nothing_left()?;
    data.check_clean()
}

/// A watch ends when something is mounted over what it is on.
pub fn mounted_over() -> Result<(), String> {
    let data = Data::new(0)?;
    mkdir("/tmp/w")?;
    mkdir(POINT)?;
    put(&format!("{POINT}/file"), b"")?;
    let fd = watcher()?;
    let above = mark(fd, "/tmp/w", CREATE)?;
    let point = mark(fd, POINT, CREATE)?;
    let file = mark(fd, &format!("{POINT}/file"), MODIFY)?;
    mount_there()?;
    check!(
        path_call(SYS_TRUNCATE, &format!("{POINT}/file"), 1) == 0,
        "truncate"
    );
    put(&format!("{POINT}/new"), b"")?;
    put("/tmp/w/beside", b"")?;
    expect(
        fd,
        "covered",
        &[
            (point, IGNORED, ""),
            (file, IGNORED, ""),
            (above, CREATE, "beside"),
        ],
    )?;
    unmount_there()?;
    close(fd);
    nothing_left()?;
    data.check_clean()
}

/// What is done with a file whose filesystem is gone is not told of the file
/// that has its name in the next one.
pub fn open_over_unmount() -> Result<(), String> {
    let data = Data::new(0)?;
    mkdir("/tmp/w")?;
    mkdir(POINT)?;
    mount_there()?;
    let path = format!("{POINT}/file");
    let old = open(&path, O_RDWR);
    unmount_there()?;
    mount_there()?;
    let fd = watcher()?;
    let point = mark(fd, POINT, watch::ALL)?;
    let file = mark(fd, &path, watch::ALL)?;
    check!(write(old, b"x") == 1, "write");
    close(old);
    expect(fd, "the old file", &[])?;
    let new = open(&path, O_RDONLY);
    expect(
        fd,
        "the new one",
        &[(point, OPEN, "file"), (file, OPEN, "")],
    )?;
    close(new);
    close(fd);
    unmount_there()?;
    nothing_left()?;
    data.check_clean()
}

/// A file open by more names than are kept is still told of, by the first.
pub fn many_names() -> Result<(), String> {
    const NAMES: usize = 40;
    on_both(|dir| {
        let at = |name: usize| format!("{dir}/{name}");
        put(&at(0), b"")?;
        for name in 1..NAMES {
            check!(two(SYS_LINK, &at(0), &at(name)) == 0, "link {name}");
        }
        let fd = watcher()?;
        let mut files = Vec::new();
        for name in 0..NAMES {
            let path = cstr(&at(name));
            let file = syscall(2, path.as_ptr() as u64, O_RDWR, 0, 0);
            check!((file as i64) > 0, "open {name}: {file:#x}");
            files.push(file);
        }
        let of_dir = mark(fd, dir, MODIFY)?;
        for (name, file) in files.iter().enumerate() {
            check!(write(*file, b"x") == 1, "write {name}");
            let told = told(fd)?;
            let by = told.first().map(|event| event.3.clone());
            check!(
                told.len() == 1
                    && told[0].0 == of_dir
                    && (by == Some(format!("{name}")) || by == Some(String::from("0"))),
                "{name}: {told:x?}"
            );
        }
        for file in files {
            close(file);
        }
        close(fd);
        Ok(())
    })
}

/// A rename over an open file that fails leaves it, and who watches it, as they
/// were.
pub fn failed_replacement() -> Result<(), String> {
    on_both(|dir| {
        let at = |name: &str| format!("{dir}/{name}");
        put(&at("a"), b"")?;
        check!(two(SYS_LINK, &at("a"), &at("b")) == 0, "link");
        let first = open(&at("a"), O_RDWR);
        let second = open(&at("b"), O_RDWR);
        unlink(&at("a"))?;
        let fd = watcher()?;
        let of_dir = mark(fd, dir, MODIFY | MOVED_FROM | MOVED_TO | CREATE | DELETE)?;
        let file = mark(fd, &at("b"), MODIFY | DELETE_SELF | MOVE_SELF)?;
        let got = two(SYS_RENAME, &at("missing"), &at("b"));
        check!(got == errno(ENOENT), "the rename gave {got:#x}");
        check!(write(second, b"x") == 1, "write");
        let told = [(of_dir, MODIFY, "b"), (file, MODIFY, "")];
        expect(fd, "the rename that failed", &told)?;
        // Opened by the name that is gone: no directory has it.
        check!(write(first, b"x") == 1, "write");
        expect(fd, "the other", &told[1..])?;
        for fd in [first, second, fd] {
            close(fd);
        }
        Ok(())
    })
}
