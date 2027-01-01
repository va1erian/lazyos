//! Symbolic links under a confined label (docs/architecture/symlinks.md,
//! rules 4 and 5): the label's rules are asked about the link and about where
//! it leads, and it cannot make one, by a Linux call or through Messenger.

use super::*;
use crate::ipc::acl::ANY_INTERFACE;
use crate::tests::vfs_client::{code, published, with_services, Direct};
use messenger_generated::os_lazy_vfs_v1 as wire;

const PROFILE: &str = "/home/user/.apps/os.lazy.lazyweb";

const RENAME: u64 = 82;
const LINK: u64 = 86;
const SYMLINK: u64 = 88;
const READLINK: u64 = 89;
const EINVAL: i64 = -22;

fn readlink(path: &str) -> i64 {
    let (path, mut buf) = (c(path), [0u8; 64]);
    let out = buf.as_mut_ptr() as u64;
    process::linux::dispatch_for_test(READLINK, path.as_ptr() as u64, out, 64) as i64
}

/// A call on two paths.
fn two(nr: u64, first: &str, second: &str) -> i64 {
    let (first, second) = (c(first), c(second));
    process::linux::dispatch_for_test(nr, first.as_ptr() as u64, second.as_ptr() as u64, 0) as i64
}

fn symlink(target: &str, path: &str) -> i64 {
    two(SYMLINK, target, path)
}

/// Links the user left in the sandbox's own directory, to a place it may read
/// and to places it may not.
fn plant() -> Result<(), String> {
    as_plain_user();
    for (name, target) in [
        (
            "font",
            "/system/share/fonts/liberation/LiberationSans-Regular.ttf",
        ),
        ("key", "/home/user/.ssh/id_rsa"),
        ("home", "../.."),
        ("own", "cookie.jar.db"),
    ] {
        let ret = symlink(target, &format!("{PROFILE}/{name}"));
        check!(ret == 0, "planting {name}: {ret}");
    }
    check!(opens(&format!("{PROFILE}/key"), O_RDONLY), "the plain user");
    Ok(())
}

pub fn links() -> Result<(), String> {
    with_world(|| {
        plant()?;
        // A link outside the sandbox, into it.
        check!(symlink(PROFILE, "/home/user/way-in") == 0, "way-in");
        confine_as_user(RULES, &[])?;
        for name in ["font", "own"] {
            check!(opens(&format!("{PROFILE}/{name}"), O_RDONLY), "{name}");
        }
        for path in [
            format!("{PROFILE}/key"),
            format!("{PROFILE}/home/notes.txt"),
            format!("{PROFILE}/home/.ssh/id_rsa"),
            String::from("/home/user/way-in/cookie.jar.db"),
        ] {
            let got = openat(&path, O_RDONLY);
            check!(got == EPERM, "the sandbox opened {path}: {got}");
        }
        check!(
            !opens(&format!("{PROFILE}/font"), O_WRONLY),
            "a read rule wrote through a link"
        );
        for target in ["cookie.jar.db", "/home/user/.ssh/id_rsa"] {
            let got = symlink(target, &format!("{PROFILE}/new"));
            check!(got == EPERM, "the sandbox made a link: {got}");
        }
        // One that is there stays under its name, and a name `..` takes away
        // again folds alike for a link and for nothing.
        let (own, new) = (format!("{PROFILE}/own"), format!("{PROFILE}/new"));
        for nr in [RENAME, LINK] {
            let got = two(nr, &own, &new);
            check!(got == EPERM, "the sandbox gave a link a name ({nr}): {got}");
        }
        for name in ["way-in", "nothing"] {
            let back = format!("/home/user/{name}/../.apps/os.lazy.lazyweb/cookie.jar.db");
            audit::reset();
            check!(opens(&back, O_RDONLY), "{name} and back");
            let records = audit::recent(8);
            check!(records.is_empty(), "an allowed open left {records:?}");
        }
        // What `realpath` asks on its way down to a granted file.
        for above in ["/home", "/home/user", "/home/user/.apps", PROFILE] {
            let got = readlink(above);
            check!(got == EINVAL, "readlink of {above}: {got}");
        }
        check!(unlink(&format!("{PROFILE}/key")) == 0, "removing a link");
        Ok(())
    })
}

/// A FIFO is a file to a label: its rules for the path say who may open and
/// make one, by a Linux call or through Messenger.
pub fn fifos() -> Result<(), String> {
    const MKNOD: u64 = 133;
    const O_RDWR_NOW: u64 = 0o4002;
    let mkfifo = |path: &str| {
        let path = c(path);
        process::linux::dispatch_for_test(MKNOD, path.as_ptr() as u64, 0o010600, 0) as i64
    };
    with_world(|| {
        as_plain_user();
        let (own, other) = (format!("{PROFILE}/p"), String::from("/home/user/p"));
        check!(mkfifo(&own) == 0 && mkfifo(&other) == 0, "the plain user");
        confine_as_user(RULES, &[])?;
        check!(opens(&own, O_RDWR_NOW), "its own FIFO");
        let got = openat(&other, O_RDWR_NOW);
        check!(got == EPERM, "a FIFO outside: {got}");
        let got = mkfifo("/home/user/q");
        check!(got == EPERM, "the sandbox made one outside: {got}");
        check!(mkfifo(&format!("{PROFILE}/q")) == 0, "one of its own");
        with_services(|client| {
            confine_as_user(RULES, &[wire::INTERFACE_ID])?;
            let refused = [
                code(client.open_fifo(&other, wire::FIFO_ACCESS_BOTH)),
                code(client.make_fifo("/home/user/q", 0o600)),
            ];
            check!(refused == [EPERM.unsigned_abs(); 2], "service: {refused:?}");
            Ok(())
        })
    })
}

/// The Messenger service asks the same rules, and its interface is refused to
/// a label no rule gives it.
pub fn vfs_service() -> Result<(), String> {
    const REFUSED: u64 = EPERM.unsigned_abs();
    with_world(|| {
        plant()?;
        with_services(|client| {
            check!(
                code(client.read_link(&format!("{PROFILE}/key"))) == 0,
                "user"
            );
            confine_as_user(RULES, &[])?;
            let (interface, method) = (wire::INTERFACE_ID, wire::METHOD_STAT);
            check!(
                crate::ipc::authorize(task::current(), interface, method, 0).denied(),
                "a label with no rule for the interface may call it"
            );
            confine_as_user(RULES, &[interface])?;
            check!(
                !crate::ipc::authorize(task::current(), interface, method, 0).denied(),
                "the rule does not reach the interface"
            );
            check!(interface != ANY_INTERFACE, "an id of its own");
            let at = |name: &str| format!("{PROFILE}/{name}");
            check!(code(client.real_path(&at("own"))) == 0, "its own file");
            check!(code(client.real_path(&at("font"))) == 0, "a font");
            let refused = [
                ("a link", code(client.symlink("own", &at("new")))),
                ("the key", code(client.stat(&at("key"), true))),
                ("the key's path", code(client.real_path(&at("key")))),
                ("home", code(client.stat("/home/user/notes.txt", false))),
            ];
            for (what, got) in refused {
                check!(got == REFUSED, "{what} gave {got}");
            }
            Ok(())
        })
    })
}

/// Shared memory is files too: a confined label has none, by name or through
/// Messenger, even where a rule gives it the interface.
pub fn shared_memory() -> Result<(), String> {
    use messenger_generated::os_lazy_shm_v1 as shm;
    const REFUSED: u64 = EPERM.unsigned_abs();
    with_world(|| {
        published(|| {
            let client = shm::Client::try_connect(Direct).map_err(|_| "connect")?;
            as_plain_user();
            check!(code(client.create("theirs", 0o666)) == 0, "the plain user");
            confine_as_user(RULES, &[shm::INTERFACE_ID])?;
            let refused = [
                ("create", code(client.create("new", 0o600))),
                ("read", code(client.read("theirs", 0, 1))),
                ("write", code(client.write("theirs", 0, b"x"))),
                ("stat", code(client.stat("theirs"))),
                ("list", code(client.list(""))),
                ("remove", code(client.remove("theirs"))),
            ];
            for (what, got) in refused {
                check!(got == REFUSED, "{what} gave {got}");
            }
            let got = openat("/dev/shm/theirs", O_RDONLY);
            check!(got == EPERM, "the sandbox opened an object: {got}");
            Ok(())
        })
    })
}

/// Message queues go by the same rules, as files of `/dev/mqueue`.
pub fn message_queues() -> Result<(), String> {
    use messenger_generated::os_lazy_mqueue_v1 as mqueue;
    const REFUSED: u64 = EPERM.unsigned_abs();
    const MQ_OPEN: u64 = 240;
    with_world(|| {
        published(|| {
            let client = mqueue::Client::try_connect(Direct).map_err(|_| "connect")?;
            as_plain_user();
            let made = code(client.create("theirs", 0o666, 1, 8));
            check!(made == 0, "the plain user: {made}");
            confine_as_user(RULES, &[mqueue::INTERFACE_ID])?;
            let refused = [
                ("create", code(client.create("new", 0o600, 1, 8))),
                ("send", code(client.send("theirs", 0, b"x", 0))),
                ("receive", code(client.receive("theirs", 0))),
                ("stat", code(client.stat("theirs"))),
                ("list", code(client.list(""))),
                ("remove", code(client.remove("theirs"))),
            ];
            for (what, got) in refused {
                check!(got == REFUSED, "{what} gave {got}");
            }
            let name = c("theirs");
            let got = process::linux::dispatch_args_for_test(
                MQ_OPEN,
                name.as_ptr() as u64,
                O_RDONLY,
                0,
                0,
            ) as i64;
            check!(got == EPERM, "the sandbox opened a queue: {got}");
            as_plain_user();
            check!(code(client.remove("theirs")) == 0, "remove");
            Ok(())
        })
    })
}

/// A sandbox watches what it may read and nothing else, by either way in. A
/// refusal does not say whether the file exists.
pub fn file_watches() -> Result<(), String> {
    use messenger_generated::os_lazy_fswatch_v1 as fswatch;
    const INIT: u64 = 294;
    const ADD: u64 = 254;
    const ALL: u32 = crate::fs::watch::ALL;
    with_world(|| {
        plant()?;
        published(|| {
            let client = fswatch::Client::try_connect(Direct).map_err(|_| "connect")?;
            confine_as_user(RULES, &[fswatch::INTERFACE_ID])?;
            let by_call = process::linux::dispatch_for_test(INIT, 0, 0, 0);
            let served = client.open().map_err(|_| "open")?;
            let linux = |path: &str| {
                let path = c(path);
                let (path, mask) = (path.as_ptr() as u64, u64::from(ALL));
                process::linux::dispatch_for_test(ADD, by_call, path, mask) as i64
            };
            let own = format!("{PROFILE}/own");
            check!(linux(&own) > 0, "its own file: {}", linux(&own));
            check!(code(client.add(served, &own, ALL, true)) == 0, "its own");
            for path in [
                format!("{PROFILE}/key"),
                String::from("/home/user/.ssh/id_rsa"),
                String::from("/home/user/.ssh"),
                String::from("/home/user"),
                String::from("/home/user/no-such-file"),
            ] {
                let got = (linux(&path), code(client.add(served, &path, ALL, true)));
                check!(got == (EPERM, EPERM.unsigned_abs()), "{path}: {got:?}");
            }
            check!(code(client.close(served)) == 0, "close");
            process::linux::dispatch_for_test(3, by_call, 0, 0);
            Ok(())
        })
    })
}
