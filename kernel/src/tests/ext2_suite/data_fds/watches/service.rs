//! `os.lazy.fswatch.v1`: the same watchers through Messenger.

use super::*;
use crate::arch::time::monotonic_ns;
use crate::fs::watch::{CREATE, DELETE, IGNORED, MODIFY, OVERFLOW};
use crate::ipc::kernel_services::fswatch::WAIT_MAX_MS;
use crate::tests::vfs_client::{code, published, Direct};
use messenger_generated::os_lazy_fswatch_v1 as wire;

pub(super) type Client = wire::Client<Direct>;

pub(super) fn with_client(body: impl FnOnce(&Client) -> Result<(), String>) -> Result<(), String> {
    published(|| match Client::try_connect(Direct) {
        Ok(client) => body(&client),
        Err(error) => Err(format!("connect: {}", error.message())),
    })
}

pub(super) fn say(error: libmessenger::client::CallError) -> String {
    String::from(error.message())
}

/// Changes made by Linux calls are told here, and a watcher opened here is a
/// descriptor `read` takes.
pub fn methods() -> Result<(), String> {
    on_both(|dir| {
        with_client(|client| {
            let at = |name: &str| format!("{dir}/{name}");
            let fd = client.open().map_err(say)?;
            let watch = client.add(fd, dir, CREATE, true).map_err(say)?;
            put(&at("one"), b"")?;
            put(&at("two"), b"")?;
            let got = client.read(fd, 0).map_err(say)?;
            let names: Vec<_> = got.iter().map(|change| &change.name[..]).collect();
            check!(names == ["one", "two"], "{got:?}");
            let same = |change: &wire::Change| {
                (change.watch, change.events, change.cookie) == (watch, CREATE, 0)
            };
            check!(got.iter().all(same), "{got:?}");
            // Of both halves of a move.
            client.add(fd, dir, 0xc0, true).map_err(say)?;
            check!(two(SYS_RENAME, &at("one"), &at("three")) == 0, "rename");
            let got = client.read(fd, 0).map_err(say)?;
            check!(
                got.len() == 2 && got[0].cookie != 0 && got[0].cookie == got[1].cookie,
                "{got:?}"
            );
            // Either side's calls work on the descriptor.
            let other = mark(u64::from(fd), &at("two"), MODIFY)?;
            check!(path_call(SYS_TRUNCATE, &at("two"), 1) == 0, "truncate");
            let got = client.read(fd, 0).map_err(say)?;
            check!(got.len() == 1 && got[0].watch == other as u32, "{got:?}");
            client.remove(fd, watch).map_err(say)?;
            let got = client.read(fd, 0).map_err(say)?;
            check!(got.len() == 1 && got[0].events == IGNORED, "{got:?}");
            // A link, or what it names.
            make("two", &at("link"))?;
            check!(
                client.add(fd, &at("link"), MODIFY, true).map_err(say)? == other as u32,
                "not the target"
            );
            check!(
                client.add(fd, &at("link"), MODIFY, false).map_err(say)? != other as u32,
                "the target"
            );
            client.close(fd).map_err(say)?;
            check!(read(u64::from(fd), 64) == Err(errno(EBADF)), "open");
            nothing_left()
        })
    })
}

pub fn refusals() -> Result<(), String> {
    on_both(|dir| {
        with_client(|client| {
            let fd = client.open().map_err(say)?;
            let file = format!("{dir}/file");
            put(&file, b"")?;
            check!(path_call(SYS_CHMOD, &file, 0o600) == 0, "chmod");
            let plain = open(&file, O_RDONLY) as u32;
            let none = format!("{dir}/none");
            let nul = format!("{dir}/fi\0le");
            let over = WAIT_MAX_MS + 1;
            let add = |fd, path: &str, events| code(client.add(fd, path, events, true));
            let cases = [
                ("nothing asked", add(fd, dir, 0), EINVAL),
                ("unknown", add(fd, dir, 0x1001), EINVAL),
                ("no file", add(fd, &none, MODIFY), ENOENT),
                ("relative", add(fd, "file", MODIFY), EINVAL),
                ("NUL", add(fd, &nul, MODIFY), EINVAL),
                ("another kind", add(plain, dir, MODIFY), EBADF),
                ("another kind", code(client.read(plain, 0)), EBADF),
                ("another kind", code(client.close(plain)), EBADF),
                ("closed", code(client.close(60)), EBADF),
                ("no watch", code(client.remove(fd, 1)), EINVAL),
                ("no number", code(client.remove(fd, u32::MAX)), EINVAL),
                ("nothing yet", code(client.read(fd, 0)), EAGAIN),
                ("still nothing", code(client.read(fd, 20)), 110),
                ("a long wait", code(client.read(fd, over)), EINVAL),
            ];
            for (what, got, want) in cases {
                check!(got == want, "{what} gave {got}, not {want}");
            }
            // The rights are the caller's own.
            as_user(Cred {
                uid: 1000,
                gid: 1000,
                ..Cred::ROOT
            });
            let secret = add(fd, &file, MODIFY);
            as_user(Cred::ROOT);
            check!(secret == EACCES, "another user: {secret}");
            close(u64::from(plain));
            client.close(fd).map_err(say)
        })
    })
}

/// A wait ends in time; an answer holds what fits, and the next the rest.
pub fn waits() -> Result<(), String> {
    on_both(|dir| {
        with_client(|client| {
            let fd = client.open().map_err(say)?;
            client.add(fd, dir, CREATE | DELETE, true).map_err(say)?;
            let start = monotonic_ns();
            let got = code(client.read(fd, 30));
            let took = (monotonic_ns() - start) / 1_000_000;
            check!(got == 110 && took >= 30, "{got} after {took} ms");
            let path = format!("{dir}/{}", "n".repeat(255));
            for _ in 0..40 {
                put(&path, b"")?;
                unlink(&path)?;
            }
            let (mut total, mut answers) = (0, 0);
            while let Ok(got) = client.read(fd, 0) {
                let whole = got.iter().all(|change| change.events & OVERFLOW == 0);
                check!(whole && !got.is_empty(), "{} changes", got.len());
                total += got.len();
                answers += 1;
            }
            check!(total == 80 && answers > 1, "{total} in {answers}");
            client.close(fd).map_err(say)
        })
    })
}
