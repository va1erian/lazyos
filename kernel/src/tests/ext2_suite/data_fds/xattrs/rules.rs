//! Who may read, change and list which attribute.

use super::*;
use crate::tests::ext2_suite::data_fds::attrs::{ALICE, BOB};

const SYS_CHOWN: u64 = 92;
const SYS_MKNOD: u64 = 133;
const FIFO_MODE: u64 = 0o010666;

/// A file of `who`'s at `path` with these bits.
fn file_of(who: Cred, path: &str, mode: u64) -> Result<(), String> {
    as_user(Cred::ROOT);
    put(path, b"")?;
    let (uid, gid) = (u64::from(who.uid), u64::from(who.gid));
    let name = cstr(path);
    let got = syscall(SYS_CHOWN, name.as_ptr() as u64, uid, gid, 0);
    check!(got == 0, "chown {path}: {got:#x}");
    chmod(path, mode)
}

/// A `user.` attribute is read and written like the file's contents, by the
/// bits and not by who owns it.
pub fn permissions() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/f");
        file_of(ALICE, &path, 0o600)?;
        give(&path, "user.k", b"v")?;
        for (mode, read, write) in [
            (0o604, 0, EACCES),
            (0o602, EACCES, 0),
            (0o606, 0, 0),
            (0o660, EACCES, EACCES),
        ] {
            as_user(Cred::ROOT);
            chmod(&path, mode)?;
            as_user(BOB);
            let got = why_not(&path, "user.k");
            check!(got == read, "{base}: {mode:o}: read gave {got}");
            let want = if write == 0 { 0 } else { errno(write) };
            let got = [set(&path, "user.bob", b"v"), remove(&path, "user.bob")];
            check!(got == [want; 2], "{base}: {mode:o}: {got:x?}");
            // The names are metadata, as on Linux.
            check!(list(&path) == Ok(vec![String::from("user.k")]), "{base}");
        }
        // An owner has no more right than the bits give.
        as_user(Cred::ROOT);
        chmod(&path, 0o400)?;
        as_user(ALICE);
        check!(why_not(&path, "user.k") == 0, "{base}: alice reads");
        let got = set(&path, "user.k", b"w");
        check!(got == errno(EACCES), "{base}: alice's 0400: {got:#x}");
        as_user(Cred::ROOT);
        unlink(&path)?;
    }
    data.check_clean()
}

/// `trusted.` is root's and hidden from the rest, `security.` is root's to
/// change and anybody's to read, even of a file they own.
pub fn owners_of_names() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let path = format!("{base}/f");
        file_of(BOB, &path, 0o600)?;
        for name in ["user.k", "trusted.k", "security.k"] {
            give(&path, name, b"root's")?;
        }
        check!(list(&path).map(|names| names.len()) == Ok(3), "{base}");
        as_user(BOB);
        for name in ["trusted.k", "security.k", "trusted.new", "security.new"] {
            let got = [set(&path, name, b"bob's"), remove(&path, name)];
            check!(got == [errno(EPERM); 2], "{base}: {name}: {got:x?}");
        }
        let got = ["trusted.k", "trusted.new", "security.k", "security.new"]
            .map(|name| why_not(&path, name));
        check!(got == [ENODATA, ENODATA, 0, ENODATA], "{base}: {got:?}");
        check!(
            list(&path) == Ok(["security.k", "user.k"].map(String::from).to_vec()),
            "{base}: {:?}",
            list(&path)
        );
        // `security.` is read where the contents are not.
        as_user(ALICE);
        check!(why_not(&path, "security.k") == 0, "{base}: alice");
        check!(why_not(&path, "user.k") == EACCES, "{base}: alice");
        as_user(Cred::ROOT);
        check!(
            get(&path, "trusted.k") == Ok(b"root's".to_vec()),
            "{base}: changed"
        );
        unlink(&path)?;
    }
    data.check_clean()
}

/// Only files and directories have `user.` attributes, for root too.
pub fn kinds_of_nodes() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let (link, pipe) = (format!("{base}/l"), format!("{base}/p"));
        make("nowhere", &link)?;
        check!(path_call(SYS_MKNOD, &pipe, FIFO_MODE) == 0, "mkfifo");
        for on in [On::Link(&link), On::Path(&pipe)] {
            let got = [
                set_on(&on, "user.k", b"v", 0),
                remove_on(&on, "user.k"),
                get_on(&on, "user.k").err().unwrap_or(0),
            ];
            let want = [errno(EPERM), errno(EPERM), errno(ENODATA)];
            check!(got == want, "{base}: {got:x?}");
            check!(set_on(&on, "security.k", b"v", 0) == 0, "{base}");
            check!(
                list_on(&on) == Ok(vec![String::from("security.k")]),
                "{base}: {:?}",
                list_on(&on)
            );
        }
        unlink(&link)?;
        unlink(&pipe)?;
    }
    data.check_clean()
}

/// In a directory everybody writes to, only its owner says something about it.
pub fn sticky_directory() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let dir = format!("{base}/shared");
        shared_dir(&dir, 0o1777)?;
        as_user(BOB);
        check!(set(&dir, "user.k", b"v") == errno(EPERM), "{base}: bob");
        as_user(Cred::ROOT);
        give(&dir, "user.k", b"v")?;
        as_user(BOB);
        check!(why_not(&dir, "user.k") == 0, "{base}: bob reads");
        as_user(Cred::ROOT);
        chmod(&dir, 0o777)?;
        as_user(BOB);
        check!(remove(&dir, "user.k") == 0, "{base}: not sticky");
        as_user(Cred::ROOT);
        rmdir(&dir)?;
    }
    data.check_clean()
}

/// A path leads nowhere through a directory one may not search; a descriptor
/// was led there already.
pub fn search_permission() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let dir = format!("{base}/d");
        let path = format!("{dir}/f");
        mkdir(&dir)?;
        file_of(BOB, &path, 0o666)?;
        give(&path, "security.k", b"v")?;
        as_user(BOB);
        let fd = open(&path, O_RDONLY);
        as_user(Cred::ROOT);
        chmod(&dir, 0o700)?;
        as_user(BOB);
        for got in [
            set(&path, "user.k", b"v"),
            remove(&path, "user.k"),
            list(&path).err().unwrap_or(0),
            get(&path, "security.k").err().unwrap_or(0),
        ] {
            check!(got == errno(EACCES), "{base}: {got:#x}");
        }
        let on = On::Fd(fd);
        check!(set_on(&on, "user.k", b"v", 0) == 0, "{base}: by fd");
        check!(get_on(&on, "user.k") == Ok(b"v".to_vec()), "{base}: by fd");
        // But what the file allows is asked again.
        as_user(Cred::ROOT);
        chmod(&path, 0)?;
        as_user(BOB);
        check!(
            set_on(&on, "user.k", b"w", 0) == errno(EACCES),
            "{base}: the file's own bits"
        );
        close(fd);
        as_user(Cred::ROOT);
        unlink(&path)?;
        rmdir(&dir)?;
    }
    data.check_clean()
}
