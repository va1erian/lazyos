//! `os.lazy.mqueue.v1`: the same queues through Messenger, answered as the
//! caller.

use super::waiting::{give_way_until, with_receiver, with_sender, COUNT, NAME};
use super::*;
use crate::arch::time::monotonic_ns;
use crate::ipc::kernel_services::mqueue::WAIT_MAX_MS;
use core::sync::atomic::Ordering;

/// What one side sends the other receives.
pub fn methods() -> Result<(), String> {
    world(|| {
        with_client(|client| {
            client.create("ours", 0o666, 3, 16).map_err(say)?;
            client.send("ours", 1, b"late", 0).map_err(say)?;
            client.send("ours", 9, b"soon", 0).map_err(say)?;
            let fd = open("ours", O_RDWR, 0, None).map_err(errno)?;
            check!(attributes(fd) == Ok([0, 3, 16, 2]), "the sizes");
            check!(receive(fd, 16) == Ok((9, b"soon".to_vec())), "Linux");
            check!(send(fd, b"linux", 4) == Ok(0), "send");
            let got = client.receive("ours", 0).map_err(say)?;
            check!((got.priority, &got.data[..]) == (4, b"linux"), "{got:?}");

            let info = client.stat("ours").map_err(say)?;
            let sizes = (info.capacity, info.message_size, info.waiting);
            check!(sizes == (3, 16, 1), "{info:?}");
            check!((info.mode, info.uid) == (0o644, 0), "{info:?}");
            make("theirs", 1, 1)?;
            check!(client.list("").map_err(say)? == ["ours", "theirs"], "list");
            check!(client.list("ours").map_err(say)? == ["theirs"], "after");
            client.remove("theirs").map_err(say)?;
            check!(open("theirs", O_RDWR, 0, None) == Err(ENOENT), "gone");
            // The longest message fits a reply.
            client.create("long", 0o600, 1, 8192).map_err(say)?;
            let long = alloc::vec![0xA5; 8192];
            client.send("long", 0, &long, 0).map_err(say)?;
            check!(client.receive("long", 0).map_err(say)?.data == long, "long");
            Ok(())
        })
    })
}

pub fn refusals() -> Result<(), String> {
    world(|| {
        with_client(|client| {
            client.create("q", 0o600, 1, 8).map_err(say)?;
            let new =
                |name: &str, mode, messages, size| code(client.create(name, mode, messages, size));
            let over = WAIT_MAX_MS + 1;
            let cases = [
                ("taken", new("q", 0o600, 1, 8), EEXIST),
                ("mode", new("x", 0o1000, 1, 8), EINVAL),
                ("no messages", new("x", 0o600, 0, 8), EINVAL),
                ("messages", new("x", 0o600, 11, 8), EINVAL),
                ("size", new("x", 0o600, 1, 8193), EINVAL),
                ("slash", new("a/b", 0o600, 1, 8), EACCES),
                ("NUL", new("a\0b", 0o600, 1, 8), EINVAL),
                ("long name", new(&"n".repeat(256), 0, 1, 8), ENAMETOOLONG),
                ("none", code(client.send("x", 0, b"", 0)), ENOENT),
                ("none", code(client.stat("x")), ENOENT),
                ("none", code(client.remove("x")), ENOENT),
                ("empty", code(client.receive("q", 0)), EAGAIN),
                ("empty, wait", code(client.receive("q", 20)), ETIMEDOUT),
                ("long wait", code(client.receive("q", over)), EINVAL),
                ("too long", code(client.send("q", 0, &[0; 9], 0)), EMSGSIZE),
                ("priority", code(client.send("q", 32768, b"", 0)), EINVAL),
                ("fits", code(client.send("q", 0, &[0; 8], 0)), 0),
                ("full", code(client.send("q", 0, b"", 0)), EAGAIN),
                ("full, wait", code(client.send("q", 0, b"", 20)), ETIMEDOUT),
            ];
            for (what, got, want) in cases {
                check!(got == want, "{what} gave {got}, not {want}");
            }
            Ok(())
        })
    })
}

/// One handle, three users: each call has the rights of whoever makes it.
pub fn acts_as_its_caller() -> Result<(), String> {
    world(|| {
        with_client(|client| {
            let me = task::current();
            credentials::set(me, USER);
            client.create("mine", 0o600, 2, 8).map_err(say)?;
            client.create("inbox", 0o622, 2, 8).map_err(say)?;
            client.send("mine", 0, b"secret", 0).map_err(say)?;
            credentials::set(me, OTHER);
            let got = [
                ("send", code(client.send("mine", 0, b"x", 0)), EACCES),
                ("receive", code(client.receive("mine", 0)), EACCES),
                ("remove", code(client.remove("mine")), EPERM),
                ("read the inbox", code(client.receive("inbox", 0)), EACCES),
                // The umask took the write bits.
                ("the inbox", code(client.send("inbox", 0, b"x", 0)), EACCES),
            ];
            credentials::set(me, Cred::ROOT);
            for (what, got, want) in got {
                check!(got == want, "{what} gave {got}, not {want}");
            }
            let info = client.stat("mine").map_err(say)?;
            check!(
                (info.uid, info.gid, info.waiting) == (1000, 1000, 1),
                "{info:?}"
            );
            Ok(())
        })
    })
}

/// All there may be, with the longest names.
pub fn lists_in_pages() -> Result<(), String> {
    world(|| {
        with_client(|client| {
            let name = |index: usize| format!("{index:03}{}", "z".repeat(252));
            let me = task::current();
            for index in 0..QUEUES_MAX {
                // As many users as it takes.
                let uid = 2000 + (index / USER_QUEUES) as u32;
                credentials::set(me, Cred { uid, ..USER });
                client.create(&name(index), 0o600, 1, 1).map_err(say)?;
            }
            check!(code(client.create("more", 0o600, 1, 1)) == ENOSPC, "more");
            credentials::set(me, Cred::ROOT);
            let (mut seen, mut pages): (Vec<String>, _) = (Vec::new(), 0);
            loop {
                let after = seen.last().cloned().unwrap_or_default();
                let page = client.list(&after).map_err(say)?;
                if page.is_empty() {
                    break;
                }
                pages += 1;
                seen.extend(page);
            }
            check!(seen.len() == QUEUES_MAX && pages > 1, "{}", seen.len());
            for (index, got) in seen.iter().enumerate() {
                check!(*got == name(index), "{index} is {got}");
            }
            Ok(())
        })
    })
}

/// A call that waits ends with the message, or the room, it waited for.
pub fn waits() -> Result<(), String> {
    world(|| {
        with_client(|client| {
            client.create(NAME, 0o600, 1, 8).map_err(say)?;
            let fd = open(NAME, O_RDWR, 0, None).map_err(errno)?;
            with_sender(fd, || {
                for round in 0..20u32 {
                    let got = client.receive(NAME, WAIT_MAX_MS).map_err(say)?;
                    check!(got.data == round.to_le_bytes(), "{round}: {got:?}");
                }
                Ok(())
            })?;
            while receive_until(fd, 8, Some([0, 0])).is_ok() {}
            with_receiver(fd, || {
                for round in 1..=20u32 {
                    client.send(NAME, round, b"m", WAIT_MAX_MS).map_err(say)?;
                }
                give_way_until("the last", || COUNT.load(Ordering::Acquire) == 20)
            })?;
            let start = monotonic_ns();
            check!(code(client.receive(NAME, 30)) == ETIMEDOUT, "30 ms");
            let took = monotonic_ns() - start;
            check!(took >= 25_000_000, "over after {took} ns");
            Ok(())
        })
    })
}
