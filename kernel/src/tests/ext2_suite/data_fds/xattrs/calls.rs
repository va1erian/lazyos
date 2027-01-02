//! What the twelve calls store, answer and refuse.

use super::*;
use crate::fs::watch::ATTRIB;
use crate::tests::userbuf::UserBuf;
use crate::user_ptr;

const INOTIFY_ADD: u64 = 254;
const INOTIFY_INIT1: u64 = 294;
const O_NONBLOCK: u64 = 0o4000;

/// Every length and name goes in and comes out, by the sizes `getfattr` asks
/// for first.
pub fn round_trip() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/f");
        put(&path, b"contents")?;
        check!(list(&path) == Ok(Vec::new()), "{base}: {:?}", list(&path));
        for (name, len) in [("user.empty", 0), ("user.a", 1), ("user.long", 300)] {
            let value = pattern_bytes(3, len);
            give(&path, name, &value)?;
            check!(get(&path, name) == Ok(value), "{base}: {name}");
        }
        let names = list(&path);
        check!(
            names
                == Ok(["user.a", "user.empty", "user.long"]
                    .map(String::from)
                    .to_vec()),
            "{base}: {names:?}"
        );
        // No room asked for: the length alone.
        let name = cstr("user.long");
        let on = On::Path(&path);
        let len = call(GETXATTR, &on, [name.as_ptr() as u64, 0, 0, 0]);
        check!(len == 300, "{base}: length {len:#x}");
        let len = call(LISTXATTR, &on, [0, 0, 0, 0]);
        check!(len == 28, "{base}: list length {len:#x}");
        // Exactly enough is enough, and a byte less is not.
        let mut buf = [0u8; 300];
        for (room, want) in [(300, 300), (299, errno(ERANGE))] {
            let out = buf.as_mut_ptr() as u64;
            let got = call(GETXATTR, &on, [name.as_ptr() as u64, out, room, 0]);
            check!(got == want, "{base}: room for {room}: {got:#x}");
        }
        for (room, want) in [(28, 28), (27, errno(ERANGE))] {
            let got = call(LISTXATTR, &on, [buf.as_mut_ptr() as u64, room, 0, 0]);
            check!(got == want, "{base}: list into {room}: {got:#x}");
        }
        give(&path, "user.a", b"another")?;
        check!(get(&path, "user.a") == Ok(b"another".to_vec()), "{base}");
        check!(remove(&path, "user.a") == 0, "{base}: remove");
        check!(why_not(&path, "user.a") == ENODATA, "{base}: it stayed");
        check!(
            remove(&path, "user.a") == errno(ENODATA),
            "{base}: removed twice"
        );
        check!(slurp(&path)? == b"contents", "{base}: the contents changed");
        unlink(&path)?;
    }
    data.check_clean()
}

pub fn flags_and_names() -> Result<(), String> {
    let data = Data::new(0)?;
    let long = format!("user.{}", "n".repeat(251));
    for base in BASES {
        let path = format!("{base}/f");
        put(&path, b"")?;
        for (flags, want) in [
            (XATTR_REPLACE, errno(ENODATA)),
            (XATTR_CREATE | XATTR_REPLACE, errno(EINVAL)),
            (4, errno(EINVAL)),
            (XATTR_CREATE, 0),
            (XATTR_CREATE, errno(EEXIST)),
            (XATTR_REPLACE, 0),
            // The argument is an int.
            (1 << 32, 0),
        ] {
            let got = set_on(&On::Path(&path), "user.k", b"v", flags);
            check!(got == want, "{base}: flags {flags}: {got:#x}");
        }
        for (name, want) in [
            ("", ERANGE),
            (long.as_str(), ERANGE),
            ("user.", EINVAL),
            ("user", EOPNOTSUPP),
            ("nobody.x", EOPNOTSUPP),
            ("system.posix_acl_access", EOPNOTSUPP),
            ("\u{e9}", EOPNOTSUPP),
        ] {
            let got = [set(&path, name, b"v"), remove(&path, name)];
            check!(got == [errno(want); 2], "{base}: {name:?}: {got:x?}");
            check!(why_not(&path, name) == want, "{base}: get {name:?}");
        }
        let got = set(&path, "user.big", &vec![1; 65537]);
        check!(got == errno(E2BIG), "{base}: over 64 KiB: {got:#x}");
        give(&path, &long[..255], b"the longest name")?;
        check!(why_not(&path, &long[..255]) == 0, "{base}: the longest");
        for path in [format!("{base}/none"), String::new()] {
            let got = [set(&path, "user.k", b"v"), remove(&path, "user.k")];
            check!(got == [errno(ENOENT); 2], "{path}: {got:x?}");
            check!(list(&path) == Err(errno(ENOENT)), "{path}: list");
        }
        unlink(&path)?;
    }
    data.check_clean()
}

/// Pointers no program may hand out are `EFAULT`, and change nothing.
pub fn bad_buffers() -> Result<(), String> {
    let data = Data::new(0)?;
    put("/data/f", b"")?;
    give("/data/f", "user.k", b"value")?;
    // The good ones are a program's own memory: path, name, value.
    let user = UserBuf::new(4096)?;
    user.write(0, &cstr("/data/f"))?;
    user.write(64, &cstr("user.k"))?;
    user.write(128, b"wrong")?;
    let (path, name, value) = (user.addr(), user.addr() + 64, user.addr() + 128);
    let calls = |bad: u64| {
        [
            (SETXATTR, [bad, name, value, 5, 0]),
            (SETXATTR, [path, bad, value, 5, 0]),
            (SETXATTR, [path, name, bad, 5, 0]),
            (GETXATTR, [bad, name, value, 5, 0]),
            (GETXATTR, [path, bad, value, 5, 0]),
            (GETXATTR, [path, name, bad, 5, 0]),
            (LISTXATTR, [bad, value, 64, 0, 0]),
            (LISTXATTR, [path, bad, 64, 0, 0]),
            (REMOVEXATTR, [bad, name, 0, 0, 0]),
            (REMOVEXATTR, [path, bad, 0, 0, 0]),
        ]
    };
    let kernel = [0u8; 64];
    let previous = user_ptr::set_trust_kernel_pointers(false);
    let mut wrong = None;
    for bad in [0, 1 << 63, u64::MAX - 7, kernel.as_ptr() as u64] {
        for (nr, args) in calls(bad) {
            let got = call_raw(nr, args);
            if got != errno(EFAULT) {
                wrong.get_or_insert((nr, bad, got));
            }
        }
    }
    let good = call_raw(GETXATTR, [path, name, value, 5, 0]);
    user_ptr::set_trust_kernel_pointers(previous);
    check!(wrong.is_none(), "call, pointer, result: {wrong:x?}");
    check!(good == 5, "good pointers: {good:#x}");
    check!(kernel == [0; 64], "the kernel was written to");
    check!(get("/data/f", "user.k") == Ok(b"value".to_vec()), "changed");
    unlink("/data/f")?;
    data.check_clean()
}

fn call_raw(nr: u64, args: [u64; 5]) -> u64 {
    let [a1, a2, a3, a4, a5] = args;
    process::linux::dispatch_args6_for_test(nr, [a1, a2, a3, a4, a5, 0])
}

/// The plain calls are about what a link leads to, the `l` ones about itself.
pub fn links() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let (path, link) = (format!("{base}/f"), format!("{base}/l"));
        put(&path, b"")?;
        make("f", &link)?;
        give(&link, "user.k", b"file")?;
        check!(get(&path, "user.k") == Ok(b"file".to_vec()), "{base}");
        let itself = On::Link(&link);
        check!(
            list_on(&itself) == Ok(Vec::new()),
            "{base}: the link has it"
        );
        let got = set_on(&itself, "trusted.k", b"link", 0);
        check!(got == 0, "{base}: lsetxattr {got:#x}");
        check!(why_not(&link, "trusted.k") == ENODATA, "{base}: both");
        check!(
            get_on(&itself, "trusted.k") == Ok(b"link".to_vec()),
            "{base}: lgetxattr"
        );
        check!(remove_on(&itself, "trusted.k") == 0, "{base}: lremove");
        check!(remove(&link, "user.k") == 0, "{base}: remove through it");
        check!(list(&path) == Ok(Vec::new()), "{base}: it stayed");
        unlink(&path)?;
        check!(list(&link) == Err(errno(ENOENT)), "{base}: dangling");
        unlink(&link)?;
    }
    data.check_clean()
}

/// By descriptor, whatever it was opened for, after a rename and after the
/// last name went.
pub fn descriptors() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let (path, other) = (format!("{base}/f"), format!("{base}/g"));
        put(&path, b"x")?;
        let fd = open(&path, O_RDONLY);
        let on = On::Fd(fd);
        check!(set_on(&on, "user.k", b"1", 0) == 0, "{base}: fsetxattr");
        check!(get(&path, "user.k") == Ok(b"1".to_vec()), "{base}");
        let (from, to) = (cstr(&path), cstr(&other));
        syscall(SYS_RENAME, from.as_ptr() as u64, to.as_ptr() as u64, 0, 0);
        check!(get_on(&on, "user.k") == Ok(b"1".to_vec()), "{base}: moved");
        unlink(&other)?;
        check!(set_on(&on, "user.l", b"2", 0) == 0, "{base}: unlinked");
        check!(
            list_on(&on) == Ok(["user.k", "user.l"].map(String::from).to_vec()),
            "{base}: {:?}",
            list_on(&on)
        );
        check!(remove_on(&on, "user.k") == 0, "{base}: fremovexattr");
        close(fd);
        // A directory's descriptor.
        let dir = format!("{base}/d");
        mkdir(&dir)?;
        let fd = open(&dir, O_RDONLY);
        check!(set_on(&On::Fd(fd), "user.d", b"3", 0) == 0, "{base}: dir");
        check!(get(&dir, "user.d") == Ok(b"3".to_vec()), "{base}: dir");
        close(fd);
        rmdir(&dir)?;
    }
    for fd in [60, u64::MAX] {
        let on = On::Fd(fd);
        check!(set_on(&on, "user.k", b"", 0) == errno(EBADF), "{fd:#x}");
        check!(get_on(&on, "user.k") == Err(errno(EBADF)), "{fd:#x}");
        check!(list_on(&on) == Err(errno(EBADF)), "{fd:#x}");
        check!(remove_on(&on, "user.k") == errno(EBADF), "{fd:#x}");
    }
    data.check_clean()
}

/// What no filesystem holds has no attributes and takes none.
pub fn made_up_files() -> Result<(), String> {
    let data = Data::new(0)?;
    for path in ["/proc", "/proc/self/status", "/dev/null"] {
        let got = set(path, "trusted.k", b"v");
        check!(got == errno(EOPNOTSUPP), "{path}: {got:#x}");
        check!(list(path) == Ok(Vec::new()), "{path}: {:?}", list(path));
        let got = why_not(path, "security.capability");
        check!(got == EOPNOTSUPP, "{path}: read gave {got}");
    }
    let mut ends = [0u32; 2];
    check!(
        syscall(SYS_PIPE, ends.as_mut_ptr() as u64, 0, 0, 0) == 0,
        "pipe"
    );
    let on = On::Fd(u64::from(ends[0]));
    check!(set_on(&on, "user.k", b"v", 0) == errno(EPERM), "a pipe");
    check!(get_on(&on, "user.k") == Err(errno(ENODATA)), "a pipe: get");
    check!(remove_on(&on, "user.k") == errno(EPERM), "a pipe: remove");
    check!(list_on(&on) == Ok(Vec::new()), "a pipe: list");
    for fd in ends {
        close(u64::from(fd));
    }
    data.check_clean()
}

pub fn survives_remount() -> Result<(), String> {
    let data = Data::new(0)?;
    put("/data/f", b"")?;
    give("/data/f", "user.k", b"kept")?;
    give("/data/f", "trusted.k", b"kept too")?;
    syscall(SYS_SYNC, 0, 0, 0, 0);
    data.remount()?;
    check!(get("/data/f", "user.k") == Ok(b"kept".to_vec()), "user.k");
    check!(
        get("/data/f", "trusted.k") == Ok(b"kept too".to_vec()),
        "trusted.k"
    );
    unlink("/data/f")?;
    syscall(SYS_SYNC, 0, 0, 0, 0);
    data.check_clean()
}

pub fn read_only_volume() -> Result<(), String> {
    let data = Data::new(0)?;
    put("/data/f", b"")?;
    give("/data/f", "user.k", b"v")?;
    syscall(SYS_SYNC, 0, 0, 0, 0);
    data.disk.set_read_only(true);
    data.remount()?;
    let got = [
        set("/data/f", "user.k", b"w"),
        remove("/data/f", "user.k"),
        set("/data/f", "user.new", b"w"),
    ];
    check!(got == [errno(EROFS); 3], "{got:x?}");
    check!(get("/data/f", "user.k") == Ok(b"v".to_vec()), "reading");
    data.disk.set_read_only(false);
    data.remount()?;
    unlink("/data/f")?;
    syscall(SYS_SYNC, 0, 0, 0, 0);
    data.check_clean()
}

/// A change moves the `ctime` alone, and whoever watches the file hears of it
/// once; a refused one is not told.
pub fn changes_are_told() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/f");
        put(&path, b"")?;
        let old = crate::fs::vfs::AttrRequest::Times {
            atime: Some(crate::fs::vfs::Stamp::At(5)),
            mtime: Some(crate::fs::vfs::Stamp::At(6)),
        };
        crate::fs::abi_setattr(Id::ROOT, &path, old).map_err(fs_error)?;
        let open = open(&path, O_RDONLY);
        let watch = syscall(INOTIFY_INIT1, O_NONBLOCK, 0, 0, 0);
        let name = cstr(&path);
        let mask = u64::from(ATTRIB);
        let wd = syscall(INOTIFY_ADD, watch, name.as_ptr() as u64, mask, 0);
        check!(wd as i64 > 0, "{base}: watch {wd:#x}");
        let told = || read(watch, 4096).map_or(0, |bytes| bytes.len() / 16);
        give(&path, "user.k", b"v")?;
        check!(told() == 1, "{base}: setxattr");
        check!(set_on(&On::Fd(open), "user.l", b"v", 0) == 0, "{base}");
        check!(told() == 1, "{base}: fsetxattr");
        check!(remove(&path, "user.none") == errno(ENODATA), "{base}");
        check!(told() == 0, "{base}: a refusal was told");
        check!(remove(&path, "user.k") == 0, "{base}: remove");
        check!(told() == 1, "{base}: removexattr");
        let times = crate::fs::abi_stat(Id::ROOT, &path)
            .map_err(fs_error)?
            .times;
        check!(
            (times.atime, times.mtime) == (5, 6) && times.ctime > 6,
            "{base}: {times:?}"
        );
        close(watch);
        close(open);
        unlink(&path)?;
    }
    data.check_clean()
}
