//! Whose links are followed, and that a link gives nobody more than they had.

use super::*;
use crate::fs::vfs::{may_follow, FsError, Last, Meta};

/// A service's identity: below the first human uid, and not root.
const SERVICE: Cred = Cred::new(50, 50, 0, 0, 0);

fn meta(mode: u16, uid: u32) -> Result<Meta, String> {
    let mut meta = crate::fs::abi_stat(Id::ROOT, "/tmp").map_err(fs_error)?;
    meta.mode = mode;
    meta.uid = uid;
    Ok(meta)
}

/// The rule itself, for every kind of follower, directory and link owner.
pub fn may_follow_table() -> Result<(), String> {
    let data = Data::new(0)?;
    const PLAIN: u16 = 0o040755;
    const OPEN: u16 = 0o040777;
    const STICKY: u16 = 0o041777;
    // (follower, directory mode, directory owner, link owner, allowed)
    let cases = [
        // A person, outside a shared directory: anybody's link.
        (1000, PLAIN, 0, 2000, true),
        (1000, OPEN, 0, 2000, true),
        // Sticky, but not writable by everybody.
        (1000, 0o041755, 0, 2000, true),
        // Shared: their own, or the directory owner's.
        (1000, STICKY, 0, 1000, true),
        (1000, STICKY, 0, 0, true),
        (1000, STICKY, 0, 2000, false),
        (1000, STICKY, 2000, 2000, true),
        // Root and the services: root's or their own, wherever it is.
        (0, PLAIN, 1000, 1000, false),
        (0, STICKY, 1000, 1000, false),
        (0, PLAIN, 1000, 0, true),
        (0, PLAIN, 0, 50, false),
        (50, PLAIN, 0, 50, true),
        (50, PLAIN, 0, 0, true),
        (50, PLAIN, 50, 1000, false),
        (999, PLAIN, 0, 1000, false),
    ];
    for (who, mode, dir_owner, link_owner, allowed) in cases {
        let got = may_follow(
            Id::new(who, 100),
            &meta(mode, dir_owner)?,
            &meta(0o120777, link_owner)?,
        );
        let want = if allowed {
            Ok(())
        } else {
            Err(FsError::Access)
        };
        check!(
            got == want,
            "uid {who}, directory {mode:o} of {dir_owner}, link of {link_owner}: {got:?}"
        );
    }
    data.check_clean()
}

/// The `/tmp` attack: bob leaves a link where alice's program will write.
pub fn sticky_directory() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let dir = format!("{base}/shared");
        let at = |name: &str| format!("{dir}/{name}");
        shared_dir(&dir, 0o1777)?;
        put(&format!("{base}/public"), b"public")?;
        as_user(attrs::BOB);
        make("../public", &at("bob"))?;
        as_user(attrs::ALICE);
        make("../public", &at("alice"))?;
        for (who, own, other) in [(attrs::ALICE, "alice", "bob"), (attrs::BOB, "bob", "alice")] {
            as_user(who);
            check!(open_error(&at(own), O_RDONLY) == 0, "{base}: {own}'s own");
            for flags in [O_RDONLY, O_CREAT | O_WRONLY] {
                let got = open_error(&at(other), flags);
                check!(got == errno(EACCES), "{base}: {other}'s: {got:#x}");
            }
            check!(stat(&at(other)) == Err(errno(EACCES)), "{base}: stat");
            // Looking at it, without following, is nobody's risk.
            check!(readlink(&at(other)).is_ok(), "{base}: readlink");
            check!(
                path_call(SYS_UNLINK, &at(other), 0) != 0,
                "{base}: the sticky bit let another user's link go"
            );
        }
        as_user(Cred::ROOT);
        unlink(&at("alice"))?;
        unlink(&at("bob"))?;
        unlink(&format!("{base}/public"))?;
        rmdir(&dir)?;
    }
    data.check_clean()
}

/// Root and a service are not led anywhere by a user's link, in any
/// directory; they follow root's and their own, and users follow root's.
pub fn system_identities() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let dir = format!("{base}/open");
        let at = |name: &str| format!("{dir}/{name}");
        shared_dir(&dir, 0o777)?;
        mkdir(&format!("{base}/victim"))?;
        put(&format!("{base}/victim/f"), b"system")?;
        make("../victim", &at("root"))?;
        as_user(attrs::ALICE);
        make("../victim", &at("alice"))?;
        as_user(SERVICE);
        make("../victim", &at("service"))?;
        let table = [
            (Cred::ROOT, [true, false, false]),
            (SERVICE, [true, false, true]),
            (attrs::ALICE, [true, true, true]),
            (attrs::BOB, [true, true, true]),
        ];
        for (who, allowed) in table {
            as_user(who);
            for (name, allowed) in ["root", "alice", "service"].iter().zip(allowed) {
                let want = if allowed { 0 } else { errno(EACCES) };
                let got = open_error(&at(&format!("{name}/f")), O_RDONLY);
                check!(
                    got == want,
                    "{base}: uid {} through {name}'s link: {got:#x}",
                    who.uid
                );
            }
        }
        // What the link steers root away from is untouched by a delete.
        as_user(Cred::ROOT);
        check!(
            path_call(SYS_UNLINK, &at("alice/f"), 0) == errno(EACCES),
            "{base}: root deleted through alice's link"
        );
        // A borrowed link: only its owner or root gives a link another name.
        as_user(attrs::BOB);
        check!(
            two(SYS_LINK, &at("root"), &at("borrowed")) == errno(EPERM),
            "{base}: bob gave root's link a name"
        );
        as_user(Cred::ROOT);
        for name in ["root", "alice", "service"] {
            unlink(&at(name))?;
        }
        rmdir(&dir)?;
        unlink(&format!("{base}/victim/f"))?;
        rmdir(&format!("{base}/victim"))?;
    }
    data.check_clean()
}

/// Neither a private directory on the way to a link nor the target's own
/// bits are passed by having a link.
pub fn both_ends_are_judged() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        put(&at("secret"), b"secret")?;
        put(&at("public"), b"public")?;
        check!(path_call(SYS_CHMOD, &at("secret"), 0o600) == 0, "chmod");
        mkdir(&at("private"))?;
        make("../public", &at("private/l"))?;
        check!(path_call(SYS_CHMOD, &at("private"), 0o700) == 0, "chmod");
        make("secret", &at("to-secret"))?;
        make("private/l", &at("to-private"))?;
        as_user(attrs::BOB);
        for name in ["to-secret", "private/l", "to-private"] {
            let got = open_error(&at(name), O_RDONLY);
            check!(got == errno(EACCES), "{base}: bob opens {name}: {got:#x}");
        }
        check!(
            readlink(&at("private/l")) == Err(errno(EACCES)),
            "{base}: bob reads a link in a private directory"
        );
        as_user(Cred::ROOT);
        for name in ["to-secret", "to-private", "private/l", "secret", "public"] {
            unlink(&at(name))?;
        }
        rmdir(&at("private"))?;
    }
    data.check_clean()
}

/// A directory or a file swapped for a link after the path was resolved: the
/// operation says `ELOOP`, and the place the link leads to is untouched.
pub fn swap_fails_closed() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        mkdir(&at("mine"))?;
        put(&at("mine/f"), b"mine")?;
        mkdir(&at("theirs"))?;
        put(&at("theirs/f"), b"theirs")?;
        let id = Id::ROOT;
        let path = crate::fs::abi_follow(id, "/", &at("mine/f"), Last::Follow);
        let path = path.map_err(fs_error)?;
        check!(path == at("mine/f"), "resolved to {path}");
        check!(two(SYS_RENAME, &at("mine"), &at("moved")) == 0, "swap out");
        make("theirs", &at("mine"))?;
        let outcomes = [
            ("stat", crate::fs::abi_stat(id, &path).err()),
            ("read", crate::fs::abi_read(id, &path).err()),
            ("write", crate::fs::abi_write(id, &path, 0, b"X").err()),
            ("unlink", crate::fs::abi_unlink(id, &path).err()),
            (
                "create",
                crate::fs::abi_create(id, &at("mine/new"), 0o644).err(),
            ),
        ];
        for (what, error) in outcomes {
            check!(error == Some(FsError::Loop), "{base}: {what}: {error:?}");
        }
        check!(slurp(&at("theirs/f"))? == b"theirs", "{base}: redirected");
        unlink(&at("mine"))?;
        for dir in ["moved", "theirs"] {
            unlink(&at(&format!("{dir}/f")))?;
            rmdir(&at(dir))?;
        }
    }
    data.check_clean()
}

/// A name that `..` takes away again gives the same answer whether it is a
/// link, a file or nothing, when its directory is out of the caller's reach.
pub fn dot_dot_tells_nothing() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        mkdir(&at("private"))?;
        put(&at("private/file"), b"f")?;
        make("file", &at("private/link"))?;
        check!(path_call(SYS_CHMOD, &at("private"), 0o700) == 0, "chmod");
        for (who, want) in [(attrs::BOB, errno(EACCES)), (Cred::ROOT, 0)] {
            as_user(who);
            for name in ["file", "link", "missing"] {
                let got = path_call(SYS_STAT, &at(&format!("private/{name}/../..")), {
                    &mut [0u64; 18] as *mut _ as u64
                });
                check!(got == want, "{base}: uid {}, {name}: {got:#x}", who.uid);
            }
        }
        unlink(&at("private/link"))?;
        unlink(&at("private/file"))?;
        rmdir(&at("private"))?;
    }
    data.check_clean()
}

/// A trusted link stays where its owner put it: another user who may write
/// the directory can remove it, and not rename it.
pub fn renaming_is_the_owners() -> Result<(), String> {
    let data = Data::new(0)?;
    for base in BASES {
        let dir = format!("{base}/open");
        let at = |name: &str| format!("{dir}/{name}");
        shared_dir(&dir, 0o777)?;
        make("t", &at("root"))?;
        put(&at("file"), b"f")?;
        as_user(attrs::ALICE);
        make("t", &at("alice"))?;
        as_user(attrs::BOB);
        for name in ["root", "alice"] {
            let got = two(SYS_RENAME, &at(name), &at("moved"));
            check!(got == errno(EPERM), "{base}: bob moved {name}: {got:#x}");
        }
        check!(
            two(SYS_RENAME, &at("file"), &at("f2")) == 0,
            "{base}: a file"
        );
        // Taking its place is a removal.
        check!(two(SYS_RENAME, &at("f2"), &at("root")) == 0, "{base}: over");
        as_user(attrs::ALICE);
        check!(two(SYS_RENAME, &at("alice"), &at("a2")) == 0, "{base}: own");
        as_user(Cred::ROOT);
        check!(two(SYS_RENAME, &at("a2"), &at("a3")) == 0, "{base}: root");
        unlink(&at("a3"))?;
        unlink(&at("root"))?;
        rmdir(&dir)?;
    }
    data.check_clean()
}
