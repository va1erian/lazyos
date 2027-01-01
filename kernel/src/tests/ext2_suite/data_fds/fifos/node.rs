//! The node: what makes one, what it looks like, and its names.

use super::*;

/// The `d_type` of `name` in directory `dir`.
fn entry_type(dir: &str, name: &str) -> Result<u8, String> {
    let fd = end(dir, O_RDONLY | O_DIRECTORY)?;
    let mut buf = vec![0u8; 2048];
    let got = syscall(SYS_GETDENTS64, fd, buf.as_mut_ptr() as u64, 2048, 0) as usize;
    close(fd);
    let mut at = 0;
    while at < got.min(2048) {
        let len = usize::from(u16::from_le_bytes([buf[at + 16], buf[at + 17]]));
        let text = &buf[at + 19..at + len];
        if text.split(|&b| b == 0).next() == Some(name.as_bytes()) {
            return Ok(buf[at + 18]);
        }
        at += len;
    }
    Err(format!("{dir} does not list {name}"))
}

pub fn is_a_node() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/p");
        as_user(Cred::ROOT);
        check!(
            mknod(&path, u64::from(S_IFIFO) | 0o640) == 0,
            "{base}: make"
        );
        let node = stat(&path).map_err(|e| format!("stat: {e:#x}"))?;
        check!(
            node.mode == S_IFIFO | 0o640 && node.size == 0 && node.uid == 0,
            "{base}: {node:?}"
        );
        const DT_FIFO: u8 = 1;
        check!(entry_type(base, "p")? == DT_FIFO, "{base}: entry type");
        check!(path_call(SYS_CHMOD, &path, 0o600) == 0, "{base}: chmod");
        let mode = stat(&path).map(|n| n.mode);
        check!(mode == Ok(S_IFIFO | 0o600), "{base}: {mode:x?}");
        unlink(&path)?;
        check!(stat(&path).is_err(), "{base}: still there");
    }
    nothing_open()?;
    data.check_clean()
}

/// Regular files and FIFOs, and nothing else for anybody.
pub fn mknod_kinds() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/n");
        for kind in [0, 0o100000] {
            check!(mknod(&path, kind | 0o644) == 0, "{base}: a file");
            let mode = stat(&path).map(|n| n.mode & S_IFMT);
            check!(mode == Ok(0o100000), "{base}: {mode:x?}");
            unlink(&path)?;
        }
        let refused = [
            ("character device", 0o020000, EPERM),
            ("block device", 0o060000, EPERM),
            ("directory", 0o040000, EPERM),
            ("socket", 0o140000, EPERM),
            ("link", 0o120000, EINVAL),
            ("every bit", 0o170000, EINVAL),
        ];
        for (what, kind, want) in refused {
            let got = mknod(&path, kind | 0o666);
            check!(got == errno(want), "{base}: root's {what}: {got:#x}");
            check!(stat(&path).is_err(), "{base}: a {what} was made");
        }
    }
    data.check_clean()
}

pub fn refusals() -> Result<(), String> {
    let data = Data::new(0)?;
    let kind = u64::from(S_IFIFO) | 0o600;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        put(&at("f"), b"f")?;
        make("nowhere", &at("l"))?;
        fifo(&at("p"))?;
        let cases = [
            ("taken by a file", mknod(&at("f"), kind), EEXIST),
            ("taken by a link", mknod(&at("l"), kind), EEXIST),
            ("taken by a FIFO", mknod(&at("p"), kind), EEXIST),
            ("taken by a device", mknod("/dev/null", kind), EEXIST),
            ("below a file", mknod(&at("f/p"), kind), ENOTDIR),
            ("below a FIFO", mknod(&at("p/p"), kind), ENOTDIR),
            ("no directory", mknod(&at("x/p"), kind), ENOENT),
            ("empty", mknod("", kind), ENOENT),
            ("a slash", mknod(&at("x/"), kind), ENOENT),
            ("truncate", path_call(SYS_TRUNCATE, &at("p"), 0), EINVAL),
            ("rmdir", path_call(SYS_RMDIR, &at("p"), 0), ENOTDIR),
        ];
        for (what, got, want) in cases {
            check!(got == errno(want), "{base}: {what}: {got:#x}");
        }
        let name = cstr("q");
        let dir = end(base, O_RDONLY | O_DIRECTORY)?;
        let got = syscall(SYS_MKNODAT, dir, name.as_ptr() as u64, kind, 0);
        check!(got == 0 && stat(&at("q")).is_ok(), "{base}: at {got:#x}");
        close(dir);
        for name in ["f", "l", "p", "q"] {
            unlink(&at(name))?;
        }
    }
    data.check_clean()
}

/// Renaming and linking treat it as any file that is no directory.
pub fn names() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        fifo(&at("p"))?;
        mkdir(&at("d"))?;
        let ino = stat(&at("p")).map(|n| n.ino);
        check!(two(SYS_LINK, &at("p"), &at("d/q")) == 0, "{base}: link");
        check!(two(SYS_RENAME, &at("p"), &at("r")) == 0, "{base}: rename");
        check!(
            stat(&at("d/q")).map(|n| n.ino) == ino && stat(&at("r")).map(|n| n.ino) == ino,
            "{base}: another node"
        );
        let over = two(SYS_RENAME, &at("d"), &at("r"));
        check!(
            over == errno(ENOTDIR),
            "{base}: a directory over: {over:#x}"
        );
        put(&at("f"), b"f")?;
        check!(two(SYS_RENAME, &at("f"), &at("r")) == 0, "{base}: over it");
        check!(slurp(&at("r"))? == b"f", "{base}: the file");
        unlink(&at("r"))?;
        unlink(&at("d/q"))?;
        rmdir(&at("d"))?;
    }
    data.check_clean()
}

pub fn survives_remount() -> Result<(), String> {
    let data = Data::new(0)?;
    fifo("/data/p")?;
    data.remount()?;
    let mode = stat("/data/p").map(|n| n.mode & S_IFMT);
    check!(mode == Ok(S_IFIFO), "after a remount: {mode:x?}");
    let (reader, writer) = both("/data/p")?;
    check!(write(writer, b"new") == 3, "write");
    check!(read(reader, 8) == Ok(b"new".to_vec()), "read");
    close(reader);
    close(writer);
    unlink("/data/p")?;
    data.check_clean()
}
