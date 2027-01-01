//! How a path with links in it resolves.

use super::*;

pub fn open_flags() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        put(&at("f"), b"f")?;
        mkdir(&at("d"))?;
        make("f", &at("l"))?;
        make("d", &at("dl"))?;
        make("missing", &at("dangling"))?;
        let cases = [
            ("l", O_RDONLY | O_NOFOLLOW, ELOOP),
            ("dangling", O_RDONLY | O_NOFOLLOW, ELOOP),
            ("dangling", O_RDONLY, ENOENT),
            ("l", O_CREAT | O_EXCL | O_WRONLY, EEXIST),
            ("dangling", O_CREAT | O_EXCL | O_WRONLY, EEXIST),
            ("l", O_RDONLY | O_DIRECTORY, ENOTDIR),
            ("dl", O_WRONLY, EISDIR),
            ("dl", O_RDONLY | O_DIRECTORY, 0),
            // Only the last component is what `O_NOFOLLOW` is about.
            ("dl/../f", O_RDONLY | O_NOFOLLOW, 0),
            ("f", O_RDONLY | O_NOFOLLOW, 0),
        ];
        for (name, flags, want) in cases {
            let got = open_error(&at(name), flags);
            check!(
                got == errno(want),
                "{base}: open({name}, {flags:#o}) gave {got:#x}, not {want}"
            );
        }
        for name in ["l", "dl", "dangling", "f"] {
            unlink(&at(name))?;
        }
        rmdir(&at("d"))?;
    }
    data.check_clean()
}

/// `O_CREAT` through a dangling link makes the target; truncation and writes
/// through a link reach the target.
pub fn create_through() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let (l, f) = (format!("{base}/l"), format!("{base}/made"));
        make("made", &l)?;
        put(&l, b"through")?;
        check!(readlink(&l).as_deref() == Ok("made"), "{base}: the link");
        check!(slurp(&f)? == b"through", "{base}: the made file");
        put(&l, b"cut")?;
        check!(slurp(&f)? == b"cut", "{base}: truncated and written");
        unlink(&f)?;
        unlink(&l)?;
        make("no/such", &l)?;
        check!(
            open_error(&l, O_CREAT | O_WRONLY) == errno(ENOENT),
            "{base}: a target in a missing directory"
        );
        unlink(&l)?;
    }
    data.check_clean()
}

/// A link to a directory is a directory to every call that walks through it,
/// and the working directory it gives is the real one.
pub fn directories() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        mkdir(&at("real"))?;
        make("real", &at("link"))?;
        put(&at("link/f"), b"inside")?;
        check!(slurp(&at("real/f"))? == b"inside", "{base}: create below");
        mkdir(&at("link/sub"))?;
        make("../f", &at("link/sub/up"))?;
        check!(slurp(&at("link/sub/up"))? == b"inside", "{base}: chain");
        check!(path_call(SYS_CHDIR, &at("link"), 0) == 0, "{base}: chdir");
        check!(task::cwd() == at("real"), "{base}: cwd {}", task::cwd());
        check!(slurp("sub/up")? == b"inside", "{base}: relative");
        check!(path_call(SYS_CHDIR, "/", 0) == 0, "chdir back");
        unlink(&at("link/sub/up"))?;
        rmdir(&at("link/sub"))?;
        unlink(&at("link/f"))?;
        unlink(&at("link"))?;
        rmdir(&at("real"))?;
    }
    data.check_clean()
}

/// `..` after a link leaves the directory the link leads to.
pub fn dot_dot_leaves_the_target() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        mkdir(&at("a"))?;
        mkdir(&at("a/b"))?;
        put(&at("a/f"), b"beside the target")?;
        put(&at("f"), b"beside the link")?;
        make("a/b", &at("l"))?;
        check!(
            slurp(&at("l/../f"))? == b"beside the target",
            "{base}: `..` folded before the link was followed"
        );
        for name in ["l", "f", "a/f"] {
            unlink(&at(name))?;
        }
        rmdir(&at("a/b"))?;
        rmdir(&at("a"))?;
    }
    data.check_clean()
}

/// A trailing slash asks for the directory behind a link.
pub fn trailing_slash() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        mkdir(&at("d"))?;
        put(&at("f"), b"f")?;
        make("d", &at("dl"))?;
        let real = stat(&at("d"));
        check!(lstat(&at("dl/")) == real, "{base}: lstat of link/");
        check!(lstat(&at("dl/.")) == real, "{base}: lstat of link/.");
        check!(
            readlink(&at("dl/")) == Err(errno(EINVAL)),
            "{base}: readlink of link/"
        );
        make("f", &at("fl"))?;
        check!(
            lstat(&at("fl/")) == Err(errno(ENOTDIR)),
            "{base}: lstat of filelink/"
        );
        make("f/", &at("sl"))?;
        check!(
            open_error(&at("sl"), O_RDONLY) == errno(ENOTDIR),
            "{base}: a link to `f/`"
        );
        unlink(&at("sl"))?;
        make("/dev/null/", &at("sl"))?;
        for name in ["/dev/null/", &at("sl")] {
            let got = open_error(name, O_RDONLY);
            check!(got == errno(ENOTDIR), "{base}: {name}: {got:#x}");
        }
        unlink(&at("sl"))?;
        for name in ["f/", "fl/"] {
            let got = open_error(&at(name), O_RDONLY);
            check!(got == errno(ENOTDIR), "{base}: open {name}: {got:#x}");
        }
        unlink(&at("fl"))?;
        for name in ["dl/", "f/"] {
            let got = path_call(SYS_UNLINK, &at(name), 0);
            check!(got == errno(ENOTDIR), "{base}: unlink {name}: {got:#x}");
        }
        check!(
            path_call(SYS_RMDIR, &at("dl/"), 0) == errno(ENOTDIR),
            "{base}: rmdir of link/"
        );
        unlink(&at("dl"))?;
        unlink(&at("f"))?;
        rmdir(&at("d"))?;
    }
    data.check_clean()
}

/// A loop ends, forty links are followed and the forty-first is not.
pub fn loops_and_depth() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        make("self", &at("self"))?;
        make("pong", &at("ping"))?;
        make("ping", &at("pong"))?;
        for name in ["self", "ping", "self/x", "ping/x"] {
            let got = open_error(&at(name), O_RDONLY);
            check!(got == errno(ELOOP), "{base}: open {name}: {got:#x}");
        }
        check!(
            open_error(&at("self"), O_CREAT | O_WRONLY) == errno(ELOOP),
            "{base}: create through a loop"
        );
        check!(
            readlink(&at("self")).as_deref() == Ok("self"),
            "a loop reads"
        );
        put(&at("n0"), b"end")?;
        let most = crate::fs::vfs::MAX_LINKS_FOLLOWED;
        for depth in 1..=most + 1 {
            make(&format!("n{}", depth - 1), &at(&format!("n{depth}")))?;
        }
        check!(slurp(&at(&format!("n{most}")))? == b"end", "{base}: {most}");
        check!(
            open_error(&at(&format!("n{}", most + 1)), O_RDONLY) == errno(ELOOP),
            "{base}: one link too many"
        );
        for depth in 0..=most + 1 {
            unlink(&at(&format!("n{depth}")))?;
        }
        for name in ["self", "ping", "pong"] {
            unlink(&at(name))?;
        }
    }
    data.check_clean()
}

/// Targets that would grow a path without end are cut off by its length.
pub fn long_paths() -> Result<(), String> {
    let data = Data::new(0)?;
    let base = "/tmp";
    // Each link expands to eight of the one before: the walk must refuse
    // long before it has looked at 8^12 names.
    mkdir("/tmp/x")?;
    make("x/..", "/tmp/e0")?;
    for depth in 1..=12 {
        let target = format!("e{}/", depth - 1).repeat(8);
        make(&target, &format!("{base}/e{depth}"))?;
    }
    let got = open_error("/tmp/e12/x", O_RDONLY);
    check!(
        got == errno(ELOOP) || got == errno(ENAMETOOLONG),
        "an exponential path gave {got:#x}"
    );
    // A target that is itself nearly PATH_MAX, twice over.
    let wide = format!("x/../{}x", "./".repeat(2000));
    make(&wide, "/tmp/wide")?;
    check!(stat("/tmp/wide") == stat("/tmp/x"), "a long target");
    let name = "n".repeat(200);
    let deep = format!("{}/", name).repeat(20);
    make(&deep, "/tmp/deep")?;
    let got = open_error(&format!("/tmp/deep/{name}/{name}"), O_RDONLY);
    check!(got == errno(ENAMETOOLONG), "a path past PATH_MAX: {got:#x}");
    for name in ["wide", "deep"] {
        unlink(&format!("/tmp/{name}"))?;
    }
    for depth in 0..=12 {
        unlink(&format!("/tmp/e{depth}"))?;
    }
    rmdir("/tmp/x")?;
    data.check_clean()
}

/// A link may lead to another mount, and to a name the kernel makes up.
pub fn across_mounts() -> Result<(), String> {
    let data = Data::new(0)?;
    put("/data/f", b"on ext2")?;
    put("/tmp/f", b"in memory")?;
    make("/data/f", "/tmp/to-data")?;
    make("../tmp/f", "/data/to-tmp")?;
    check!(slurp("/tmp/to-data")? == b"on ext2", "ramfs to ext2");
    check!(slurp("/data/to-tmp")? == b"in memory", "ext2 to ramfs");
    make("/dev/null", "/tmp/null")?;
    let fd = open("/tmp/null", O_RDWR);
    check!(fd < 64, "a link to /dev/null: {fd:#x}");
    check!(read(fd, 8) == Ok(Vec::new()), "the null device reads");
    close(fd);
    for path in [
        "/tmp/to-data",
        "/data/to-tmp",
        "/tmp/null",
        "/tmp/f",
        "/data/f",
    ] {
        unlink(path)?;
    }
    data.check_clean()
}

/// `linkat` links the link, or its target with `AT_SYMLINK_FOLLOW`.
pub fn linkat_follows_on_request() -> Result<(), String> {
    const AT_SYMLINK_FOLLOW: u64 = 0x400;
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        put(&at("f"), b"f")?;
        make("f", &at("l"))?;
        for (flags, name, same_as) in [(0, "x", "l"), (AT_SYMLINK_FOLLOW, "y", "f")] {
            let (old, new) = (cstr(&at("l")), cstr(&at(name)));
            let ret = filemap::sys6(
                SYS_LINKAT,
                [
                    AT_FDCWD,
                    old.as_ptr() as u64,
                    AT_FDCWD,
                    new.as_ptr() as u64,
                    flags,
                    0,
                ],
            );
            check!(ret == 0, "{base}: linkat {flags:#x}: {ret:#x}");
            check!(
                lstat(&at(name)).map(|n| n.ino) == lstat(&at(same_as)).map(|n| n.ino),
                "{base}: linkat {flags:#x} linked the wrong node"
            );
        }
        for name in ["x", "y", "l", "f"] {
            unlink(&at(name))?;
        }
    }
    data.check_clean()
}

/// Links may not multiply the work of one call: thirty that each add two
/// hundred names are fewer than the links allowed, and too much to look up.
pub fn work_is_bounded() -> Result<(), String> {
    const CHAIN: usize = 30;
    let data = Data::new(0)?;
    let long = "a/../".repeat(200);
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        put(&at(&format!("w{CHAIN}")), b"end")?;
        for link in 0..CHAIN {
            make(&format!("{long}w{}", link + 1), &at(&format!("w{link}")))?;
        }
        let near = at(&format!("w{}", CHAIN - 8));
        check!(slurp(&near)? == b"end", "{base}: eight links");
        let got = stat(&at("w0"));
        check!(got == Err(errno(ELOOP)), "{base}: 6,000 names: {got:?}");
        for link in 0..=CHAIN {
            unlink(&at(&format!("w{link}")))?;
        }
    }
    data.check_clean()
}

/// `AT_FDCWD` is an `int`: the same with the register's upper half clear.
pub fn dirfd_is_an_int() -> Result<(), String> {
    const FSTATAT: u64 = 262;
    const FACCESSAT2: u64 = 439;
    const NOFOLLOW: u64 = 0x100;
    let data = Data::new(0)?;
    make("nowhere", "/data/l")?;
    check!(path_call(SYS_CHDIR, "/data", 0) == 0, "chdir");
    let text = cstr("l");
    let name = text.as_ptr() as u64;
    let mut buf = [0u64; 18];
    let out = buf.as_mut_ptr() as u64;
    for dirfd in [0xFFFF_FF9C, u64::MAX - 99] {
        let got = syscall(FSTATAT, dirfd, name, out, NOFOLLOW);
        check!(got == 0, "fstatat({dirfd:#x}): {got:#x}");
        let got = syscall(FACCESSAT2, dirfd, name, 0, NOFOLLOW);
        check!(got == 0, "faccessat2({dirfd:#x}): {got:#x}");
    }
    check!(path_call(SYS_CHDIR, "/", 0) == 0, "chdir back");
    unlink("/data/l")?;
    data.check_clean()
}

/// The empty path names nothing, not the working directory: it can neither be
/// removed nor renamed by it. `faccessat2` asks about a descriptor with it.
pub fn the_empty_path() -> Result<(), String> {
    const AT_EMPTY_PATH: u64 = 0x1000;
    let data = Data::new(0)?;
    mkdir("/data/d")?;
    put("/data/f", b"f")?;
    check!(path_call(SYS_CHDIR, "/data/d", 0) == 0, "chdir");
    let calls = [
        ("rmdir", path_call(SYS_RMDIR, "", 0)),
        ("unlink", path_call(SYS_UNLINK, "", 0)),
        ("chdir", path_call(SYS_CHDIR, "", 0)),
        ("open", open_error("", O_RDONLY)),
        ("rename from", two(SYS_RENAME, "", "/data/x")),
        ("rename to", two(SYS_RENAME, "/data/f", "")),
        ("symlink", symlink("f", "")),
    ];
    for (what, got) in calls {
        check!(got == errno(ENOENT), "{what}(\"\") gave {got:#x}");
    }
    check!(stat("/data/d").is_ok(), "the working directory went");
    let empty = cstr("");
    let access = |fd: u64, flags: u64| syscall(SYS_FACCESSAT2, fd, empty.as_ptr() as u64, 4, flags);
    let name = cstr("/data/f");
    let fd = syscall(SYS_OPENAT, u64::MAX - 99, name.as_ptr() as u64, O_RDONLY, 0);
    let got = (access(fd, AT_EMPTY_PATH), access(fd, 0));
    syscall(SYS_CLOSE, fd, 0, 0, 0);
    check!(got == (0, errno(ENOENT)), "faccessat2: {got:#x?}");
    check!(path_call(SYS_CHDIR, "/", 0) == 0, "chdir back");
    rmdir("/data/d")?;
    unlink("/data/f")?;
    data.check_clean()
}
