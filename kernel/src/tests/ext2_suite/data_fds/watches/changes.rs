//! What is told of each kind of change.

use super::*;
use crate::fs::vfs::AttrRequest;
use crate::fs::watch::{
    ACCESS, ATTRIB, CLOSE_NOWRITE, CLOSE_WRITE, CREATE, DELETE, DELETE_SELF, IGNORED, IS_DIR,
    MODIFY, MOVED_FROM, MOVED_TO, MOVE_SELF, OPEN,
};

/// Names made in a watched directory and taken away.
pub fn entries() -> Result<(), String> {
    on_both(|dir| {
        let fd = watcher()?;
        let wd = mark(fd, dir, CHANGES)?;
        let at = |name: &str| format!("{dir}/{name}");
        put(&at("file"), b"")?;
        mkdir(&at("sub"))?;
        make("file", &at("link"))?;
        check!(two(SYS_LINK, &at("file"), &at("hard")) == 0, "link");
        expect(
            fd,
            "made",
            &[
                (wd, CREATE, "file"),
                (wd, CREATE | IS_DIR, "sub"),
                (wd, CREATE, "link"),
                (wd, ATTRIB, "file"),
                (wd, CREATE, "hard"),
            ],
        )?;
        for name in ["hard", "link", "file"] {
            unlink(&at(name))?;
        }
        rmdir(&at("sub"))?;
        expect(
            fd,
            "removed",
            &[
                (wd, DELETE, "hard"),
                (wd, DELETE, "link"),
                (wd, DELETE, "file"),
                (wd, DELETE | IS_DIR, "sub"),
            ],
        )?;
        // The directory itself.
        rmdir(dir)?;
        expect(fd, "gone", &[(wd, DELETE_SELF, ""), (wd, IGNORED, "")])?;
        close(fd);
        Ok(())
    })
}

/// Opening, reading, writing and closing, told to the file's watch and to its
/// directory's.
pub fn contents() -> Result<(), String> {
    on_both(|dir| {
        let path = format!("{dir}/file");
        put(&path, b"1234")?;
        let fd = watcher()?;
        let of_dir = mark(fd, dir, watch::ALL)?;
        let of_file = mark(fd, &path, watch::ALL)?;
        let both = |kinds: &[u32]| {
            let told = |&kind: &u32| [(of_dir, kind, "file"), (of_file, kind, "")];
            kinds.iter().flat_map(told).collect::<Vec<_>>()
        };
        let file = open(&path, O_RDONLY);
        check!(read(file, 2).is_ok() && read(file, 9).is_ok(), "read");
        // Nothing is there to read, so nothing was read.
        check!(read(file, 9) == Ok(Vec::new()), "the end");
        close(file);
        // Two reads in a row tell the two watches in turn, so neither is "the
        // same again".
        expect(fd, "reading", &both(&[OPEN, ACCESS, ACCESS, CLOSE_NOWRITE]))?;
        let file = open(&path, O_RDWR | O_TRUNC);
        check!(write(file, b"abc") == 3, "write");
        check!(syscall(SYS_FTRUNCATE, file, 1, 0, 0) == 0, "ftruncate");
        close(file);
        expect(
            fd,
            "writing",
            &both(&[MODIFY, OPEN, MODIFY, MODIFY, CLOSE_WRITE]),
        )?;
        check!(path_call(SYS_TRUNCATE, &path, 0) == 0, "truncate");
        expect(fd, "truncate", &both(&[MODIFY]))?;
        // A descriptor shared by `dup` is closed once.
        let file = open(&path, O_RDONLY);
        let twin = syscall(SYS_DUP, file, 0, 0, 0);
        close(file);
        expect(fd, "one of two", &both(&[OPEN]))?;
        close(twin);
        expect(fd, "the last", &both(&[CLOSE_NOWRITE]))?;
        close(fd);
        Ok(())
    })
}

pub fn attributes() -> Result<(), String> {
    on_both(|dir| {
        let path = format!("{dir}/file");
        put(&path, b"")?;
        let fd = watcher()?;
        let of_dir = mark(fd, dir, CHANGES)?;
        let of_file = mark(fd, &path, CHANGES)?;
        check!(path_call(SYS_CHMOD, &path, 0o600) == 0, "chmod");
        check!(path_call(SYS_CHMOD, dir, 0o700) == 0, "chmod dir");
        expect(
            fd,
            "chmod",
            &[
                (of_dir, ATTRIB, "file"),
                (of_file, ATTRIB, ""),
                (of_dir, ATTRIB | IS_DIR, ""),
            ],
        )?;
        // By a descriptor of a directory.
        let sub = format!("{dir}/sub");
        mkdir(&sub)?;
        let of_sub = mark(fd, &sub, ATTRIB)?;
        told(fd)?;
        let open = open(&sub, O_RDONLY);
        check!(syscall(SYS_FCHMOD, open, 0o700, 0, 0) == 0, "fchmod");
        close(open);
        expect(
            fd,
            "fchmod of a directory",
            &[
                (of_dir, ATTRIB | IS_DIR, "sub"),
                (of_sub, ATTRIB | IS_DIR, ""),
            ],
        )?;
        close(fd);
        Ok(())
    })
}

/// A rename within a directory, and between two, tells both halves with one
/// cookie, and the watch goes with the file.
pub fn renames() -> Result<(), String> {
    on_both(|dir| {
        let at = |name: &str| format!("{dir}/{name}");
        mkdir(&at("a"))?;
        mkdir(&at("b"))?;
        put(&at("a/one"), b"")?;
        let fd = watcher()?;
        let a = mark(fd, &at("a"), CHANGES)?;
        let b = mark(fd, &at("b"), CHANGES)?;
        let file = mark(fd, &at("a/one"), CHANGES)?;
        let mut cookies = Vec::new();
        for (from, to, of_to, name) in [("a/one", "a/two", a, "two"), ("a/two", "b/one", b, "one")]
        {
            check!(two(SYS_RENAME, &at(from), &at(to)) == 0, "rename {from}");
            let got = told(fd)?;
            let old = String::from(&from[2..]);
            check!(got.len() == 3, "{from}: {got:x?}");
            let cookie = got[0].2;
            let want = [
                (a, MOVED_FROM, cookie, old),
                (of_to, MOVED_TO, cookie, String::from(name)),
                (file, MOVE_SELF, 0, String::new()),
            ];
            check!(cookie != 0 && got == want, "{from}: {got:x?}");
            cookies.push(cookie);
        }
        check!(cookies[0] != cookies[1], "one cookie twice");
        // The watch is at the new name.
        check!(path_call(SYS_CHMOD, &at("b/one"), 0o600) == 0, "chmod");
        expect(fd, "after", &[(b, ATTRIB, "one"), (file, ATTRIB, "")])?;
        // And a new file at the old one is another.
        put(&at("a/one"), b"")?;
        expect(fd, "the old name", &[(a, CREATE, "one")])?;
        check!(
            mark(fd, &at("a/one"), CHANGES)? != file,
            "one watch for two"
        );
        // Onto itself, and onto another name of the same file: nothing happens.
        check!(two(SYS_RENAME, &at("b/one"), &at("b/one")) == 0, "itself");
        check!(two(SYS_LINK, &at("b/one"), &at("b/same")) == 0, "link");
        told(fd)?;
        check!(two(SYS_RENAME, &at("b/one"), &at("b/same")) == 0, "same");
        expect(fd, "no move", &[])?;
        close(fd);
        Ok(())
    })
}

/// A rename over a file ends the watches of that file, open or not.
pub fn replaced() -> Result<(), String> {
    on_both(|dir| {
        let at = |name: &str| format!("{dir}/{name}");
        for held in [false, true] {
            put(&at("new"), b"new")?;
            put(&at("old"), b"old")?;
            let fd = watcher()?;
            let new = mark(fd, &at("new"), CHANGES)?;
            let old = mark(fd, &at("old"), CHANGES)?;
            let file = held.then(|| open(&at("old"), O_RDONLY));
            check!(two(SYS_RENAME, &at("new"), &at("old")) == 0, "rename");
            let end = [(old, DELETE_SELF, ""), (old, IGNORED, "")];
            let moved = (new, MOVE_SELF, "");
            if let Some(file) = file {
                // It is there until its last close.
                expect(fd, "held", &[(old, ATTRIB, ""), moved])?;
                close(file);
                expect(fd, "closed", &end)?;
            } else {
                expect(fd, "replaced", &[(old, ATTRIB, ""), end[0], end[1], moved])?;
            }
            check!(path_call(SYS_TRUNCATE, &at("old"), 0) == 0, "truncate");
            expect(fd, "the new one", &[(new, MODIFY, "")])?;
            close(fd);
        }
        Ok(())
    })
}

/// Watches below a directory that is renamed go with it, and those beside it
/// do not.
pub fn directory_moves() -> Result<(), String> {
    on_both(|dir| {
        let at = |name: &str| format!("{dir}/{name}");
        for sub in ["a", "a/b", "ab"] {
            mkdir(&at(sub))?;
        }
        put(&at("a/b/file"), b"")?;
        let fd = watcher()?;
        let inner = mark(fd, &at("a/b"), CHANGES)?;
        let file = mark(fd, &at("a/b/file"), CHANGES)?;
        let beside = mark(fd, &at("ab"), CHANGES)?;
        let itself = mark(fd, &at("a"), CHANGES)?;
        check!(two(SYS_RENAME, &at("a"), &at("z")) == 0, "rename");
        expect(fd, "moved", &[(itself, MOVE_SELF, "")])?;
        check!(path_call(SYS_TRUNCATE, &at("z/b/file"), 1) == 0, "truncate");
        put(&at("ab/new"), b"")?;
        expect(
            fd,
            "after",
            &[
                (inner, MODIFY, "file"),
                (file, MODIFY, ""),
                (beside, CREATE, "new"),
            ],
        )?;
        close(fd);
        Ok(())
    })
}

/// A file removed while it is open is told of when it loses its name, and its
/// watch ends with the last close. Nobody sees the hidden name it has until
/// then, not even when its directory goes first.
pub fn removed_open() -> Result<(), String> {
    on_both(|dir| {
        let inner = format!("{dir}/inner");
        let path = format!("{inner}/file");
        for rmdir_first in [false, true] {
            mkdir(&inner)?;
            put(&path, b"")?;
            let fd = watcher()?;
            let top = mark(fd, dir, CHANGES)?;
            let of_dir = mark(fd, &inner, CHANGES)?;
            let of_file = mark(fd, &path, CHANGES)?;
            let file = open(&path, O_RDWR);
            unlink(&path)?;
            expect(
                fd,
                "unlink",
                &[(of_file, ATTRIB, ""), (of_dir, DELETE, "file")],
            )?;
            let gone = [
                (top, DELETE | IS_DIR, "inner"),
                (of_dir, DELETE_SELF, ""),
                (of_dir, IGNORED, ""),
            ];
            if rmdir_first {
                rmdir(&inner)?;
                expect(fd, "rmdir", &gone)?;
            }
            check!(write(file, b"x") == 1, "write");
            expect(fd, "write", &[(of_file, MODIFY, "")])?;
            close(file);
            expect(
                fd,
                "close",
                &[(of_file, DELETE_SELF, ""), (of_file, IGNORED, "")],
            )?;
            if !rmdir_first {
                rmdir(&inner)?;
                expect(fd, "rmdir", &gone)?;
            }
            close(fd);
        }
        Ok(())
    })
}

/// A watch through a symbolic link is on its target, and on the link itself
/// when asked.
pub fn links() -> Result<(), String> {
    on_both(|dir| {
        let at = |name: &str| format!("{dir}/{name}");
        put(&at("file"), b"")?;
        make("file", &at("link"))?;
        let fd = watcher()?;
        let file = mark(fd, &at("link"), CHANGES)?;
        check!(mark(fd, &at("file"), CHANGES)? == file, "two watches");
        let link = mark(fd, &at("link"), CHANGES | DONT_FOLLOW)?;
        check!(link != file, "one watch");
        unlink(&at("link"))?;
        expect(
            fd,
            "the link",
            &[
                (link, ATTRIB, ""),
                (link, DELETE_SELF, ""),
                (link, IGNORED, ""),
            ],
        )?;
        check!(path_call(SYS_TRUNCATE, &at("file"), 3) == 0, "truncate");
        expect(fd, "the target", &[(file, MODIFY, "")])?;
        close(fd);
        Ok(())
    })
}

/// What native programs do is told like what Linux programs do.
pub fn native() -> Result<(), String> {
    use crate::fs::vfs::{MountFlags, Vfs};
    let data = Data::new(0)?;
    let table = Vfs::new();
    let root = alloc::sync::Arc::new(crate::fs::ramfs::RamFs::new());
    let _ = table.mount(fhs::mount::ROOT, root, MountFlags::default());
    let _ = table.mount(fhs::mount::DATA, data.fs.clone(), MountFlags::default());
    let previous = crate::fs::install_native_for_test(table);
    let outcome = native_calls("/data/w");
    crate::fs::restore_native_for_test(previous);
    outcome?;
    nothing_left()?;
    data.check_clean()
}

fn native_calls(dir: &str) -> Result<(), String> {
    use crate::fs;
    mkdir(dir)?;
    let at = |name: &str| format!("{dir}/{name}");
    let fd = watcher()?;
    let wd = mark(fd, dir, watch::ALL)?;
    let (one, other) = (at("one"), at("other"));
    fs::vfs_create(Id::ROOT, &one, 0o644).map_err(fs_error)?;
    fs::vfs_write(Id::ROOT, &one, 0, b"data").map_err(fs_error)?;
    fs::vfs_truncate(Id::ROOT, &one, 1).map_err(fs_error)?;
    fs::vfs_setattr(Id::ROOT, &one, AttrRequest::Mode(0o600)).map_err(fs_error)?;
    fs::vfs_rename(Id::ROOT, &one, &other).map_err(fs_error)?;
    fs::vfs_unlink(Id::ROOT, &other).map_err(fs_error)?;
    fs::vfs_mkdir(Id::ROOT, &one, 0o755).map_err(fs_error)?;
    fs::vfs_rmdir(Id::ROOT, &one).map_err(fs_error)?;
    expect(
        fd,
        "native",
        &[
            (wd, CREATE, "one"),
            // The write and the truncation, told once.
            (wd, MODIFY, "one"),
            (wd, ATTRIB, "one"),
            (wd, MOVED_FROM, "one"),
            (wd, MOVED_TO, "other"),
            (wd, DELETE, "other"),
            (wd, CREATE | IS_DIR, "one"),
            (wd, DELETE | IS_DIR, "one"),
        ],
    )?;
    // A file that a Linux program has open is replaced: what is done with it
    // then is not done with the new one.
    put(&one, b"")?;
    put(&other, b"")?;
    let old = open(&other, O_RDWR);
    fs::vfs_rename(Id::ROOT, &one, &other).map_err(fs_error)?;
    told(fd)?;
    let of_new = mark(fd, &other, watch::ALL)?;
    close(old);
    expect(fd, "the replaced file", &[])?;
    fs::vfs_write(Id::ROOT, &other, 0, b"").map_err(fs_error)?;
    expect(fd, "nothing written", &[])?;
    fs::vfs_write(Id::ROOT, &other, 0, b"data").map_err(fs_error)?;
    let new = [(wd, MODIFY, "other"), (of_new, MODIFY, "")];
    expect(fd, "the new file", &new)?;
    close(fd);
    Ok(())
}

/// What fails changes nothing, and nothing is told.
pub fn failures() -> Result<(), String> {
    on_both(|dir| {
        let at = |name: &str| format!("{dir}/{name}");
        mkdir(&at("full"))?;
        put(&at("full/file"), b"")?;
        let fd = watcher()?;
        mark(fd, dir, watch::ALL)?;
        mark(fd, &at("full"), CHANGES)?;
        let (full, none) = (at("full"), at("none"));
        let failed = [
            ("mkdir", path_call(SYS_MKDIR, &full, 0o755)),
            ("rmdir", path_call(84, &full, 0)),
            ("unlink", path_call(SYS_UNLINK, &none, 0)),
            ("unlink a directory", path_call(SYS_UNLINK, &full, 0)),
            ("rename", two(SYS_RENAME, &none, &full)),
            ("link", two(SYS_LINK, &none, &at("new"))),
            ("open", open(&none, O_RDONLY)),
            ("open new", open(&full, O_CREAT | O_EXCL | O_RDWR)),
            ("chmod", path_call(SYS_CHMOD, &none, 0o600)),
            ("truncate", path_call(SYS_TRUNCATE, &none, 0)),
        ];
        for (what, got) in failed {
            check!((got as i64) < 0, "{what} worked: {got}");
        }
        expect(fd, "failures", &[])?;
        // What works and changes nothing.
        let nobody = u64::from(u32::MAX);
        let path = cstr(&full);
        let kept = syscall(SYS_CHOWN, path.as_ptr() as u64, nobody, nobody, 0);
        check!(kept == 0, "chown gave {kept:#x}");
        expect(fd, "nothing changed", &[])?;
        close(fd);
        Ok(())
    })
}
