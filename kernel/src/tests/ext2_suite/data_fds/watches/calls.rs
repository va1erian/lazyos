//! The calls themselves: what they take, refuse and answer.

use super::*;
use crate::fs::watch::{ATTRIB, CREATE, DELETE, IGNORED, MODIFY};

/// Asking again for a file that is watched.
pub fn masks() -> Result<(), String> {
    on_both(|dir| {
        let at = |name: &str| format!("{dir}/{name}");
        let fd = watcher()?;
        let wd = mark(fd, dir, CREATE)?;
        put(&at("a"), b"")?;
        // Another mask in place of the first.
        check!(mark(fd, dir, DELETE)? == wd, "another watch");
        put(&at("b"), b"")?;
        unlink(&at("a"))?;
        // Both.
        check!(mark(fd, dir, CREATE | MASK_ADD)? == wd, "another watch");
        put(&at("c"), b"")?;
        unlink(&at("b"))?;
        check!(
            add(fd, dir, CREATE | MASK_CREATE) == errno(EEXIST),
            "MASK_CREATE of a watched one"
        );
        expect(
            fd,
            "masks",
            &[
                (wd, CREATE, "a"),
                (wd, DELETE, "a"),
                (wd, CREATE, "c"),
                (wd, DELETE, "b"),
            ],
        )?;
        // Once, and then never again.
        check!(mark(fd, dir, CREATE | ONESHOT)? == wd, "another watch");
        put(&at("d"), b"")?;
        put(&at("e"), b"")?;
        expect(fd, "once", &[(wd, CREATE, "d"), (wd, IGNORED, "")])?;
        // More asked of one that ends leaves it one that ends.
        let wd = mark(fd, dir, CREATE | ONESHOT)?;
        check!(mark(fd, dir, DELETE | MASK_ADD)? == wd, "another watch");
        unlink(&at("d"))?;
        unlink(&at("e"))?;
        expect(fd, "once still", &[(wd, DELETE, "d"), (wd, IGNORED, "")])?;
        // A number is not used again.
        let next = mark(fd, dir, CREATE | MASK_CREATE | ONLYDIR)?;
        check!(next != wd, "the number {wd} again");
        check!(syscall(SYS_REMOVE, fd, next as u64, 0, 0) == 0, "remove");
        put(&at("f"), b"")?;
        expect(fd, "removed", &[(next, IGNORED, "")])?;
        check!(
            syscall(SYS_REMOVE, fd, next as u64, 0, 0) == errno(EINVAL),
            "removed twice"
        );
        close(fd);
        Ok(())
    })
}

pub fn refusals() -> Result<(), String> {
    on_both(|dir| {
        let file = format!("{dir}/file");
        put(&file, b"")?;
        let fd = watcher()?;
        let plain = open(&file, O_RDONLY);
        let none = format!("{dir}/none");
        let mark = syscall(SYS_REMOVE, plain, 1, 0, 0);
        let cases = [
            ("flags", syscall(SYS_INIT1, 1, 0, 0, 0), EINVAL),
            ("nothing asked", add(fd, dir, 0), EINVAL),
            ("unknown", add(fd, dir, 0x0008_0000), EINVAL),
            (
                "add and create",
                add(fd, dir, MODIFY | MASK_ADD | MASK_CREATE),
                EINVAL,
            ),
            ("no file", add(fd, &none, MODIFY), ENOENT),
            ("no name", add(fd, "", MODIFY), ENOENT),
            ("no directory", add(fd, &file, MODIFY | ONLYDIR), ENOTDIR),
            ("closed", add(60, dir, MODIFY), EBADF),
            ("another kind", add(plain, dir, MODIFY), EINVAL),
            ("another kind", mark, EINVAL),
            ("closed", syscall(SYS_REMOVE, 60, 1, 0, 0), EBADF),
            ("no watch", syscall(SYS_REMOVE, fd, 1, 0, 0), EINVAL),
            ("a write", write(fd, b"x"), EBADF),
            ("a seek", lseek(fd, 0, SEEK_SET), ESPIPE),
        ];
        for (what, got, want) in cases {
            check!(got == errno(want), "{what} gave {got:#x}, not {want}");
        }
        close(plain);
        close(fd);
        Ok(())
    })
}

pub fn bad_pointers() -> Result<(), String> {
    on_both(|dir| {
        let fd = watcher()?;
        let wd = mark(fd, dir, CREATE)?;
        put(&format!("{dir}/file"), b"")?;
        let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
        let mut kernel = [0u8; 64];
        let path = cstr(dir);
        let got = [
            syscall(SYS_ADD, fd, path.as_ptr() as u64, u64::from(CREATE), 0),
            syscall(SYS_ADD, fd, 0, u64::from(CREATE), 0),
            syscall(SYS_READ, fd, kernel.as_mut_ptr() as u64, 64, 0),
        ];
        crate::user_ptr::set_trust_kernel_pointers(trusted);
        check!(got == [errno(EFAULT); 3], "gave {got:x?}");
        check!(kernel == [0; 64], "the kernel was written to");
        // Nothing was taken for the buffer that could not hold it.
        expect(fd, "after", &[(wd, CREATE, "file")])?;
        close(fd);
        Ok(())
    })
}

/// A read gives whole events, as many as fit.
pub fn reads() -> Result<(), String> {
    on_both(|dir| {
        let fd = watcher()?;
        let wd = mark(fd, dir, CREATE)?;
        check!(read(fd, 64) == Err(errno(EAGAIN)), "nothing yet");
        // Names of 15 and 16 bytes: with their NUL, 16 and 32.
        for name in ["123456789012345", "1234567890123456"] {
            put(&format!("{dir}/{name}"), b"")?;
        }
        let mut waiting = 0i32;
        let at = &mut waiting as *mut i32 as u64;
        check!(syscall(16, fd, 0x541B, at, 0) == 0, "FIONREAD");
        check!(waiting == 32 + 48, "FIONREAD gave {waiting}");
        check!(read(fd, 31) == Err(errno(EINVAL)), "no room for one");
        check!(read(fd, 0) == Err(errno(EINVAL)), "no room at all");
        let one = read(fd, 32 + 47).map_err(|code| format!("{code:#x}"))?;
        check!(one.len() == 32, "{} bytes", one.len());
        expect(fd, "the rest", &[(wd, CREATE, "1234567890123456")])?;
        // One change told twice in a row is told once.
        let path = format!("{dir}/new");
        put(&path, b"")?;
        told(fd)?;
        mark(fd, dir, ATTRIB)?;
        for mode in [0o600, 0o644, 0o600] {
            check!(path_call(SYS_CHMOD, &path, mode) == 0, "chmod");
        }
        expect(fd, "the same", &[(wd, ATTRIB, "new")])?;
        close(fd);
        Ok(())
    })
}

/// The descriptor: what it says it is, its flags, and its sharing by `dup`.
pub fn descriptor() -> Result<(), String> {
    on_both(|dir| {
        const SYS_READLINK: u64 = 89;
        const F_GETFD: u64 = 1;
        let fd = syscall(SYS_INIT1, O_CLOEXEC, 0, 0, 0);
        let flags = |fd, what| syscall(SYS_FCNTL, fd, what, 0, 0);
        check!(flags(fd, F_GETFL) == 0, "its flags");
        check!(flags(fd, F_GETFD) == 1, "not close-on-exec");
        let plain = syscall(SYS_INIT, 0, 0, 0, 0);
        check!(flags(plain, F_GETFD) == 0, "close-on-exec");
        close(plain);
        let quick = watcher()?;
        check!(flags(quick, F_GETFL) == O_NONBLOCK, "its flags");
        close(quick);
        check!(syscall(SYS_FCNTL, fd, 4, O_NONBLOCK, 0) == 0, "F_SETFL");
        let mut shown = [0u8; 64];
        let (path, at) = (format!("/proc/self/fd/{fd}"), shown.as_mut_ptr() as u64);
        let len = syscall(SYS_READLINK, cstr(&path).as_ptr() as u64, at, 64, 0);
        let want = b"anon_inode:inotify";
        check!(shown.get(..len as usize) == Some(&want[..]), "{shown:?}");

        let wd = mark(fd, dir, CREATE)?;
        let twin = syscall(SYS_DUP, fd, 0, 0, 0);
        close(fd);
        put(&format!("{dir}/file"), b"")?;
        expect(twin, "its twin", &[(wd, CREATE, "file")])?;
        close(twin);
        Ok(())
    })
}

/// A watch takes the right to read the file, and the search of its directory.
pub fn permissions() -> Result<(), String> {
    on_both(|dir| {
        let at = |name: &str| format!("{dir}/{name}");
        check!(path_call(SYS_CHMOD, dir, 0o755) == 0, "chmod");
        shared_dir(&at("closed"), 0o711)?;
        shared_dir(&at("shut"), 0o700)?;
        for name in ["shut/open", "closed/open", "secret"] {
            put(&at(name), b"")?;
        }
        check!(path_call(SYS_CHMOD, &at("secret"), 0o600) == 0, "chmod");
        as_user(Cred {
            uid: 1000,
            gid: 1000,
            ..Cred::ROOT
        });
        let fd = watcher()?;
        let refused = ["closed", "shut", "secret", "shut/open"];
        let got = refused.map(|name| add(fd, &at(name), MODIFY));
        let open = add(fd, &at("closed/open"), MODIFY);
        close(fd);
        as_user(Cred::ROOT);
        check!(got == [errno(EACCES); 4], "gave {got:x?}");
        check!(open as i64 > 0, "a file it may read: {open:#x}");
        Ok(())
    })
}
