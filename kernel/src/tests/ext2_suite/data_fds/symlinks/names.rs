//! The link itself: made, read, listed, changed, renamed, removed, kept.

use super::*;

/// A fast target fits the inode (under 60 bytes on ext2), a slow one does
/// not; both read back whole, and `lstat` and `stat` tell link from target.
pub fn link_is_a_node() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let file = format!("{base}/file");
        put(&file, b"twelve bytes")?;
        let slow = format!("{base}/{}file", "./".repeat(40));
        for (name, target) in [("fast", "file"), ("slow", slow.as_str())] {
            let link = format!("{base}/{name}");
            make(target, &link)?;
            check!(readlink(&link).as_deref() == Ok(target), "readlink {link}");
            let own = lstat(&link).map_err(|e| format!("lstat {link}: {e:#x}"))?;
            check!(
                own.mode == S_IFLNK | 0o777 && own.size == target.len() as u64,
                "{link} is {own:?}"
            );
            let led = stat(&link).map_err(|e| format!("stat {link}: {e:#x}"))?;
            check!(Ok(&led) == stat(&file).as_ref(), "{link} leads to {led:?}");
            check!(
                led.mode & S_IFMT == S_IFREG && led.ino != own.ino,
                "{link}: {led:?} against {own:?}"
            );
            check!(slurp(&link)? == b"twelve bytes", "read through {link}");
            unlink(&link)?;
        }
        check!(slurp(&file)? == b"twelve bytes", "{base}: the target went");
        // A small buffer gets the start of the target and no terminator.
        make("file", &format!("{base}/l"))?;
        let (name, mut buf) = (cstr(&format!("{base}/l")), [b'#'; 4]);
        let n = syscall(
            SYS_READLINK,
            name.as_ptr() as u64,
            buf.as_mut_ptr() as u64,
            2,
            0,
        );
        check!(n == 2 && &buf == b"fi##", "short readlink: {n} {buf:?}");
        unlink(&format!("{base}/l"))?;
        unlink(&file)?;
    }
    data.check_clean()
}

/// What `symlink` and `readlink` refuse.
pub fn refusals() -> Result<(), String> {
    let data = Data::new(0)?;
    let long = "t".repeat(5000);
    for base in BASES {
        let (f, l) = (format!("{base}/f"), format!("{base}/l"));
        put(&f, b"f")?;
        make("nowhere", &l)?;
        let cases: [(&str, &str, String, u64); 8] = [
            ("an empty target", "", format!("{base}/x"), ENOENT),
            ("over a file", "t", f.clone(), EEXIST),
            ("over a dangling link", "t", l.clone(), EEXIST),
            ("over the root", "t", String::from("/"), EEXIST),
            ("a missing directory", "t", format!("{base}/no/x"), ENOENT),
            ("under a file", "t", format!("{f}/x"), ENOTDIR),
            ("a name with a slash", "t", format!("{base}/x/"), ENOENT),
            (
                "a reserved name",
                "t",
                format!("{base}/.unlinked-9"),
                EINVAL,
            ),
        ];
        for (what, target, path, want) in cases {
            let got = symlink(target, &path);
            check!(got == errno(want), "{base}: {what} gave {got:#x}");
        }
        check!(
            symlink(&long, &format!("{base}/x")) == errno(ENAMETOOLONG),
            "{base}: a target past PATH_MAX"
        );
        check!(readlink(&f) == Err(errno(EINVAL)), "{base}: a file");
        check!(readlink(base) == Err(errno(EINVAL)), "{base}: a directory");
        check!(
            readlink(&format!("{base}/x")) == Err(errno(ENOENT)),
            "{base}: a refused link was made"
        );
        unlink(&f)?;
        unlink(&l)?;
    }
    data.check_clean()
}

/// `unlink`, `rename` and a hard link act on the link, never on its target.
pub fn names_not_targets() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        put(&at("f"), b"kept")?;
        put(&at("other"), b"replaced")?;
        mkdir(&at("d"))?;
        make("f", &at("l"))?;
        check!(two(SYS_RENAME, &at("l"), &at("m")) == 0, "rename a link");
        check!(readlink(&at("m")).as_deref() == Ok("f"), "{base}: moved");
        check!(lstat(&at("l")) == Err(errno(ENOENT)), "{base}: old name");
        // Over a link: the link goes, its target stays.
        check!(two(SYS_RENAME, &at("other"), &at("m")) == 0, "rename over");
        check!(slurp(&at("m"))? == b"replaced", "{base}: the new file");
        check!(slurp(&at("f"))? == b"kept", "{base}: the target");
        // A link over a file.
        make("f", &at("l"))?;
        check!(
            two(SYS_RENAME, &at("l"), &at("m")) == 0,
            "a link over a file"
        );
        check!(readlink(&at("m")).as_deref() == Ok("f"), "{base}: replaced");
        // A directory and a link to one are different things.
        make("d", &at("dl"))?;
        check!(
            path_call(SYS_RMDIR, &at("dl"), 0) == errno(ENOTDIR),
            "{base}: rmdir of a link"
        );
        check!(
            two(SYS_RENAME, &at("d"), &at("dl")) == errno(ENOTDIR),
            "{base}: a directory over a link"
        );
        // A second name of the link itself.
        check!(two(SYS_LINK, &at("m"), &at("n")) == 0, "{base}: hard link");
        let (m, n) = (lstat(&at("m")), lstat(&at("n")));
        check!(m.is_ok() && m == n, "{base}: {m:?} and {n:?}");
        for name in ["m", "n", "dl", "f"] {
            unlink(&at(name))?;
        }
        rmdir(&at("d"))?;
    }
    data.check_clean()
}

/// `lchown` changes the link, `chown` and `chmod` its target, and nobody
/// gives a link's bits a meaning.
pub fn attributes() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let (f, l) = (format!("{base}/f"), format!("{base}/l"));
        put(&f, b"f")?;
        make("f", &l)?;
        let owners = |f: &str, l: &str| (stat(f).map(|n| n.uid), lstat(l).map(|n| n.uid));
        let own = |nr: u64, uid: u64| {
            let name = cstr(&l);
            syscall(nr, name.as_ptr() as u64, uid, u64::MAX, 0)
        };
        check!(own(SYS_LCHOWN, 7) == 0, "{base}: lchown");
        check!(owners(&f, &l) == (Ok(0), Ok(7)), "{base}: after lchown");
        // Root is not led by the link of user 7, not even to its own file.
        check!(own(SYS_CHOWN, 9) == errno(EACCES), "{base}: led by a user");
        check!(own(SYS_LCHOWN, 0) == 0, "{base}: lchown back");
        check!(own(SYS_CHOWN, 9) == 0, "{base}: chown");
        check!(owners(&f, &l) == (Ok(9), Ok(0)), "{base}: after chown");
        check!(path_call(SYS_CHMOD, &l, 0o600) == 0, "{base}: chmod");
        check!(
            stat(&f).map(|n| n.mode & 0o7777) == Ok(0o600)
                && lstat(&l).map(|n| n.mode & 0o7777) == Ok(0o777),
            "{base}: chmod changed the wrong node"
        );
        // Somebody else may not change either.
        as_user(attrs::BOB);
        check!(
            own(SYS_LCHOWN, 2000) == errno(EPERM),
            "{base}: bob's lchown"
        );
        as_user(Cred::ROOT);
        unlink(&l)?;
        unlink(&f)?;
    }
    data.check_clean()
}

/// Fast and slow links reach the disk and the volume checks clean.
pub fn survives_remount() -> Result<(), String> {
    let data = Data::new(0)?;
    let slow = format!("/data/{}kept", "./".repeat(300));
    put("/data/kept", b"persisted")?;
    make("kept", "/data/fast")?;
    make(&slow, "/data/slow")?;
    make("kept", "/data/gone")?;
    unlink("/data/gone")?;
    check!(syscall(SYS_SYNC, 0, 0, 0, 0) == 0, "sync failed");
    data.remount()?;
    check!(readlink("/data/fast").as_deref() == Ok("kept"), "fast");
    check!(readlink("/data/slow").as_ref() == Ok(&slow), "slow");
    check!(
        slurp("/data/slow")? == b"persisted",
        "through the slow link"
    );
    check!(
        lstat("/data/gone") == Err(errno(ENOENT)),
        "an unlinked link"
    );
    check_volume(data.disk, VOLUME_BLOCKS)?;
    for path in ["/data/fast", "/data/slow", "/data/kept"] {
        unlink(path)?;
    }
    data.check_clean()
}

pub fn read_only_volume() -> Result<(), String> {
    let data = Data::new(0)?;
    make("target", "/data/l")?;
    check!(syscall(SYS_SYNC, 0, 0, 0, 0) == 0, "sync failed");
    data.disk.set_read_only(true);
    data.remount()?;
    check!(symlink("t", "/data/x") == errno(EROFS), "symlink");
    check!(
        path_call(SYS_UNLINK, "/data/l", 0) == errno(EROFS),
        "unlink of a link"
    );
    check!(readlink("/data/l").as_deref() == Ok("target"), "readlink");
    data.disk.set_read_only(false);
    data.remount()?;
    data.check_clean()
}

/// `getdents64` types a link as `DT_LNK` (10).
pub fn directory_entries() -> Result<(), String> {
    const SYS_GETDENTS64: u64 = 217;
    let data = Data::new(0)?;
    for base in BASES {
        let dir = format!("{base}/dir");
        mkdir(&dir)?;
        make("anywhere", &format!("{dir}/link"))?;
        let fd = open(&dir, O_RDONLY | O_DIRECTORY);
        check!(fd < 64, "open {dir}: {fd:#x}");
        let mut buf = [0u8; 512];
        let got = syscall(SYS_GETDENTS64, fd, buf.as_mut_ptr() as u64, 512, 0);
        check!(got <= 512, "getdents64: {got:#x}");
        close(fd);
        let (mut at, mut kind) = (0, None);
        while at < got as usize {
            let len = u16::from_le_bytes([buf[at + 16], buf[at + 17]]) as usize;
            check!(len > 19, "{base}: a record of {len} bytes");
            if buf[at + 19..at + len].starts_with(b"link\0") {
                kind = Some(buf[at + 18]);
            }
            at += len;
        }
        check!(kind == Some(10), "{base}: the entry's type is {kind:?}");
        unlink(&format!("{dir}/link"))?;
        rmdir(&dir)?;
    }
    data.check_clean()
}
