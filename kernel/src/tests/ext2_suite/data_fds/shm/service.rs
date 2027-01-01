//! `os.lazy.shm.v1`: the same objects through Messenger, answered as the
//! caller.

use super::*;
use crate::ipc::kernel_services::shm::TRANSFER_MAX;
use crate::tests::vfs_client::{code, published, Direct};
use messenger_generated::os_lazy_shm_v1 as wire;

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

/// An object made here is `shm_open`'s, and back.
pub fn methods() -> Result<(), String> {
    let data = Data::new(0)?;
    with_client(|client| {
        client.create("ours", 0o600).map_err(say)?;
        client.resize("ours", 10).map_err(say)?;
        let wrote = client.write("ours", 6, b"messenger").map_err(say)?;
        check!(wrote == 9, "wrote {wrote}");
        check!(slurp(&at("ours"))? == *b"\0\0\0\0\0\0messenger", "Linux");

        put(&at("theirs"), b"linux")?;
        check!(client.list("").map_err(say)? == ["ours", "theirs"], "list");
        check!(client.list("ours").map_err(say)? == ["theirs"], "after");
        check!(
            client.read("theirs", 1, 100).map_err(say)? == b"inux",
            "read"
        );
        check!(client.read("theirs", 9, 4).map_err(say)?.is_empty(), "end");
        client.set_mode("theirs", 0o640).map_err(say)?;
        let info = client.stat("theirs").map_err(say)?;
        check!(
            (info.size, info.mode, info.uid, info.gid) == (5, 0o640, 0, 0),
            "{info:?}"
        );
        client.remove("ours").map_err(say)?;
        check!(errno(shm_open("ours", O_RDONLY, 0)) == ENOENT, "removed");
        check!(shm_unlink("theirs") == 0, "shm_unlink");
        check!(code(client.stat("theirs")) == ENOENT, "after shm_unlink");
        Ok(())
    })?;
    data.check_clean()
}

/// What a program has mapped and what Messenger reads and writes are one.
pub fn mapped() -> Result<(), String> {
    let data = Data::new(0)?;
    with_client(|client| {
        let fd = object("both", 1)?;
        let space = Space::new()?;
        map_in(&space, fd, 1)?;
        space.store(BASE + 8, b"stored")?;
        check!(client.read("both", 8, 6).map_err(say)? == b"stored", "read");
        client.write("both", 8, b"parcel").map_err(say)?;
        check!(space.load(BASE + 8, 6)? == b"parcel", "the mapping");
        client.remove("both").map_err(say)?;
        // It is still there for who has it, and for nobody else.
        check!(names(fhs::mount::SHM)?.len() == 3, "not parked");
        check!(client.list("").map_err(say)?.is_empty(), "a removed object");
        check!(
            space.load(BASE + 8, 6)? == b"parcel",
            "removed while mapped"
        );
        check!(munmap(BASE, PAGE_SIZE) == 0, "munmap");
        drop(space);
        close(fd);
        Ok(())
    })?;
    data.check_clean()
}

pub fn refusals() -> Result<(), String> {
    const ENAMETOOLONG: u64 = 36;
    let data = Data::new(0)?;
    with_client(|client| {
        client.create("there", 0o600).map_err(say)?;
        check!(path_call(SYS_MKDIR, &at("dir"), 0o700) == 0, "mkdir");
        let long = "n".repeat(256);
        let too_much = alloc::vec![0u8; TRANSFER_MAX + 1];
        let huge = crate::limits::shared_memory_max() + 1;
        let cases = [
            ("no name", code(client.create("", 0o600)), EINVAL),
            (".", code(client.create(".", 0o600)), EINVAL),
            ("..", code(client.stat("..")), EINVAL),
            ("a path", code(client.read("../tmp/x", 0, 1)), EINVAL),
            ("a slash", code(client.stat("/there")), EINVAL),
            ("a NUL", code(client.stat("there\0")), EINVAL),
            ("too long", code(client.create(&long, 0o600)), ENAMETOOLONG),
            ("the kernel's", code(client.stat(".unlinked-1")), EINVAL),
            ("taken", code(client.create("there", 0o600)), EEXIST),
            ("a set-id mode", code(client.create("x", 0o4700)), EINVAL),
            (
                "a wide mode",
                code(client.set_mode("there", 1 << 16)),
                EINVAL,
            ),
            ("missing", code(client.read("x", 0, 1)), ENOENT),
            ("removing nothing", code(client.remove("x")), ENOENT),
            (
                "a long read",
                code(client.read("there", 0, TRANSFER_MAX as u32 + 1)),
                EINVAL,
            ),
            (
                "a long write",
                code(client.write("there", 0, &too_much)),
                EINVAL,
            ),
            ("too big", code(client.resize("there", huge)), ENOSPC),
            ("a directory", code(client.stat("dir")), EINVAL),
            ("its mode", code(client.set_mode("dir", 0o777)), EINVAL),
            ("removing it", code(client.remove("dir")), EISDIR),
            ("growing it", code(client.resize("dir", 1)), EISDIR),
        ];
        for (what, got, want) in cases {
            check!(got == want, "{what} gave {got}, not {want}");
        }
        check!(
            code(client.write("there", u64::MAX, b"x")) != 0,
            "a write at the last offset"
        );
        check!(client.list("").map_err(say)? == ["there"], "a directory");
        client.remove("there").map_err(say)?;
        check!(path_call(84, &at("dir"), 0) == 0, "rmdir");
        Ok(())
    })?;
    data.check_clean()
}

/// One handle, two users: each call has the rights of whoever makes it.
pub fn acts_as_its_caller() -> Result<(), String> {
    let data = Data::new(0)?;
    with_client(|client| {
        let me = task::current();
        credentials::set(me, USER);
        client.create("mine", 0o600).map_err(say)?;
        client.write("mine", 0, b"secret").map_err(say)?;
        credentials::set(me, OTHER);
        let refused = [
            ("read", code(client.read("mine", 0, 6))),
            ("write", code(client.write("mine", 0, b"x"))),
            ("resize", code(client.resize("mine", 0))),
            ("chmod", code(client.set_mode("mine", 0o666))),
            ("remove", code(client.remove("mine"))),
        ];
        credentials::set(me, Cred::ROOT);
        for (what, got) in refused {
            check!(got == EACCES || got == EPERM, "{what} gave {got}");
        }
        check!(slurp(&at("mine"))? == b"secret", "changed");
        let info = client.stat("mine").map_err(say)?;
        check!((info.uid, info.gid) == (1000, 1000), "{info:?}");
        client.remove("mine").map_err(say)
    })?;
    data.check_clean()
}

/// More names than one answer holds; none is so long that no answer does.
pub fn lists_in_pages() -> Result<(), String> {
    const OBJECTS: usize = 1200;
    let data = Data::new(0)?;
    with_client(|client| {
        let long = "z".repeat(255);
        for index in 0..OBJECTS {
            client.create(&format!("o{index:05}"), 0o600).map_err(say)?;
        }
        client.create(&long, 0o600).map_err(say)?;
        let mut seen: Vec<String> = Vec::new();
        let mut pages = 0;
        loop {
            let after = seen.last().cloned().unwrap_or_default();
            let page = client.list(&after).map_err(say)?;
            if page.is_empty() {
                break;
            }
            pages += 1;
            seen.extend(page);
        }
        check!(seen.len() == OBJECTS + 1 && pages > 1, "{}", seen.len());
        check!(seen.pop() == Some(long.clone()), "the long name");
        for (index, name) in seen.iter().enumerate() {
            check!(*name == format!("o{index:05}"), "{name} at {index}");
            client.remove(name).map_err(say)?;
        }
        client.remove(&long).map_err(say)?;
        check!(client.list("").map_err(say)?.is_empty(), "the end");
        Ok(())
    })?;
    data.check_clean()
}
