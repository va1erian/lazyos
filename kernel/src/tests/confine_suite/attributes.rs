//! Extended attributes under a confined label (docs/architecture/xattrs.md):
//! a read grant to read and list, a write grant to change, by either way in.

use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::tests::vfs_client::{code, published, Direct};
use messenger_generated::os_lazy_vfs_v1 as wire;

const SETXATTR: u64 = 188;
const GETXATTR: u64 = 191;
const LISTXATTR: u64 = 194;
const FSETXATTR: u64 = 190;
const ENODATA: i64 = -61;

fn set(path: &str) -> i64 {
    let (path, name) = (c(path), c("user.k"));
    let value = b"v".as_ptr() as u64;
    let (path, name) = (path.as_ptr() as u64, name.as_ptr() as u64);
    process::linux::dispatch_args5_for_test(SETXATTR, path, name, value, 1, 0) as i64
}

fn get(path: &str) -> i64 {
    let (path, name) = (c(path), c("user.k"));
    process::linux::dispatch_for_test(GETXATTR, path.as_ptr() as u64, name.as_ptr() as u64, 0)
        as i64
}

fn list(path: &str) -> i64 {
    let path = c(path);
    process::linux::dispatch_for_test(LISTXATTR, path.as_ptr() as u64, 0, 0) as i64
}

pub fn attributes() -> Result<(), String> {
    const REFUSED: u64 = EPERM.unsigned_abs();
    with_world(|| {
        published(|| {
            let client = wire::Client::try_connect(Direct).map_err(|_| "connect")?;
            as_plain_user();
            check!(set(NOTES) == 0, "the plain user: {}", set(NOTES));
            confine_as_user(RULES, &[wire::INTERFACE_ID])?;
            // Its own file: all of it.
            let got = [get(COOKIES), set(COOKIES), get(COOKIES), list(COOKIES)];
            check!(got == [ENODATA, 0, 1, 7], "its own: {got:?}");
            // What it may only read: no change, and not for want of a right
            // on the file alone.
            let got = [list(FONT), get(FONT), set(FONT)];
            check!(got == [0, ENODATA, EPERM], "read-only: {got:?}");
            // Nothing of a file it may not read, not that it is there either.
            for path in [NOTES, "/home/user/none"] {
                let got = [get(path), set(path), list(path)];
                check!(got == [EPERM; 3], "{path}: {got:?}");
                let any = wire::ATTRIBUTE_MODE_ANY;
                let got = [
                    code(client.get_attribute(path, "user.k", false, 0)),
                    code(client.list_attributes(path, false, "")),
                    code(client.set_attribute(path, "user.k", b"", any, false)),
                    code(client.remove_attribute(path, "user.k", false)),
                ];
                check!(got == [REFUSED; 4], "{path}: {got:?}");
            }
            // A descriptor opened for reading gives no right to change, for
            // root with the label too.
            let fd = openat(FONT, O_RDONLY);
            check!(fd >= 0, "font: {fd}");
            let label = credentials::of(crate::task::current()).label_id;
            credentials::set(
                crate::task::current(),
                Cred {
                    label_id: label,
                    ..Cred::ROOT
                },
            );
            let name = c("user.k");
            let got = process::linux::dispatch_args5_for_test(
                FSETXATTR,
                fd as u64,
                name.as_ptr() as u64,
                name.as_ptr() as u64,
                1,
                0,
            ) as i64;
            close(fd);
            check!(got == EPERM, "by the descriptor: {got}");
            Ok(())
        })
    })
}
