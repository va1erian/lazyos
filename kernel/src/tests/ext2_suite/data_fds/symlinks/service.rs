//! `os.lazy.vfs.v1` (`ipc::kernel_services::vfs`): the same links through
//! Messenger, answered as the caller.

use super::*;
use crate::tests::vfs_client::{code, with_services};
use messenger_generated::os_lazy_vfs_v1 as wire;

/// Links made through Messenger are the Linux calls' links, and back.
pub fn methods() -> Result<(), String> {
    let data = Data::new(0)?;
    with_services(|client| {
        let say = |error: libmessenger::client::CallError| String::from(error.message());
        for base in BASES {
            let at = |name: &str| format!("{base}/{name}");
            put(&at("f"), b"twelve bytes")?;
            mkdir(&at("d"))?;
            client.symlink("../f", &at("d/ours")).map_err(say)?;
            make("d", &at("theirs"))?;
            check!(readlink(&at("d/ours")).as_deref() == Ok("../f"), "Linux");
            check!(client.read_link(&at("theirs")).map_err(say)? == "d", "ours");
            // A link on the way is followed, the last one on request.
            let through = at("theirs/ours");
            check!(client.read_link(&through).map_err(say)? == "../f", "way");
            let own = client.stat(&through, false).map_err(say)?;
            check!(
                own.kind == wire::NODE_KIND_SYMLINK && own.size == 4 && own.mode == 0o777,
                "{base}: the link is {own:?}"
            );
            let led = client.stat(&through, true).map_err(say)?;
            let real = stat(&at("f")).map_err(|e| format!("stat: {e:#x}"))?;
            check!(
                led.kind == wire::NODE_KIND_FILE && led.size == 12 && led.ino == real.ino,
                "{base}: the target is {led:?}"
            );
            let dir = client.stat(&at("theirs/"), false).map_err(say)?;
            check!(dir.kind == wire::NODE_KIND_DIRECTORY, "{base}: {dir:?}");
            check!(client.real_path(&through).map_err(say)? == at("f"), "real");
            client.set_owner(&through, Some(7), None).map_err(say)?;
            check!(
                lstat(&at("d/ours")).map(|n| n.uid) == Ok(7)
                    && stat(&at("f")).map(|n| n.uid) == Ok(0),
                "{base}: set_owner changed the wrong node"
            );
            for name in ["d/ours", "theirs", "f"] {
                unlink(&at(name))?;
            }
            rmdir(&at("d"))?;
        }
        Ok(())
    })?;
    data.check_clean()
}

/// Every refusal has the errno of the Linux call.
pub fn refusals() -> Result<(), String> {
    let data = Data::new(0)?;
    with_services(|client| {
        for base in BASES {
            let at = |name: &str| format!("{base}/{name}");
            put(&at("f"), b"f")?;
            make("self", &at("self"))?;
            let long = format!("/{}", "x/".repeat(3000));
            let cases = [
                ("relative", code(client.symlink("t", "x")), EINVAL),
                ("empty path", code(client.stat("", true)), EINVAL),
                ("a NUL", code(client.stat("/tmp\0x", true)), EINVAL),
                (
                    "a NUL target",
                    code(client.symlink("a\0b", &at("x"))),
                    EINVAL,
                ),
                ("too long", code(client.stat(&long, true)), ENAMETOOLONG),
                ("empty target", code(client.symlink("", &at("x"))), ENOENT),
                ("taken", code(client.symlink("t", &at("f"))), EEXIST),
                ("name/", code(client.symlink("t", &at("x/"))), ENOENT),
                ("no link", code(client.read_link(&at("f"))), EINVAL),
                ("missing", code(client.real_path(&at("x"))), ENOENT),
                ("a loop", code(client.real_path(&at("self"))), ELOOP),
                (
                    "id -1",
                    code(client.set_owner(&at("f"), Some(u32::MAX), None)),
                    EINVAL,
                ),
            ];
            for (what, got, want) in cases {
                check!(got == want, "{base}: {what} gave {got}, not {want}");
            }
            unlink(&at("self"))?;
            unlink(&at("f"))?;
        }
        Ok(())
    })?;
    data.check_clean()
}

/// One handle, four users: each call has the rights of whoever makes it, not
/// of the one who resolved the name.
pub fn acts_as_its_caller() -> Result<(), String> {
    let data = Data::new(0)?;
    with_services(|client| {
        for base in BASES {
            let at = |name: &str| format!("{base}/{name}");
            mkdir(&at("private"))?;
            make("target", &at("private/l"))?;
            check!(path_call(SYS_CHMOD, &at("private"), 0o700) == 0, "chmod");
            shared_dir(&at("shared"), 0o1777)?;
            as_user(attrs::BOB);
            let refused = [
                ("read", code(client.read_link(&at("private/l")))),
                ("stat", code(client.stat(&at("private/l"), false))),
                ("make", code(client.symlink("t", &at("private/x")))),
                ("make in root's", code(client.symlink("t", &at("x")))),
            ];
            for (what, got) in refused {
                check!(got == EACCES, "{base}: bob's {what} gave {got}");
            }
            check!(code(client.symlink("/", &at("shared/bob"))) == 0, "bob");
            check!(
                lstat(&at("shared/bob")).map(|n| n.uid) == Ok(2000),
                "{base}: the link is not bob's"
            );
            check!(
                code(client.set_owner(&at("shared/bob"), Some(0), None)) == EPERM,
                "{base}: bob gave a link away"
            );
            as_user(attrs::ALICE);
            check!(
                code(client.real_path(&at("shared/bob"))) == EACCES,
                "{base}: alice was led by bob's link in a sticky directory"
            );
            as_user(Cred::ROOT);
            check!(
                code(client.real_path(&at("shared/bob"))) == EACCES,
                "{base}: root was led by bob's link"
            );
            check!(code(client.read_link(&at("private/l"))) == 0, "root");
            unlink(&at("shared/bob"))?;
            unlink(&at("private/l"))?;
            rmdir(&at("shared"))?;
            rmdir(&at("private"))?;
        }
        Ok(())
    })?;
    data.check_clean()
}
