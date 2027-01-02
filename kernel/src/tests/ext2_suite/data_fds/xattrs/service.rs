//! `os.lazy.vfs.v1` (`ipc::kernel_services::vfs::xattr`): the same attributes
//! through Messenger, as whoever calls.

use super::*;
use crate::tests::ext2_suite::data_fds::attrs::BOB;
use crate::tests::vfs_client::{code, with_services, Client};
use messenger_generated::os_lazy_vfs_v1 as wire;

const ANY: u32 = wire::ATTRIBUTE_MODE_ANY;

/// What one side sets the other sees, links and values of every length too.
pub fn methods() -> Result<(), String> {
    let data = Data::new(0)?;
    with_services(|client| {
        let say = |error: libmessenger::client::CallError| String::from(error.message());
        for base in BASES {
            let (path, link) = (format!("{base}/f"), format!("{base}/l"));
            put(&path, b"")?;
            make("f", &link)?;
            for len in [0, 1, 800] {
                let value = pattern_bytes(3, len);
                client
                    .set_attribute(&link, "user.k", &value, ANY, true)
                    .map_err(say)?;
                check!(get(&path, "user.k") == Ok(value.clone()), "{base}");
                let got = client
                    .get_attribute(&link, "user.k", true, 0)
                    .map_err(say)?;
                check!(
                    (&got.value, got.length) == (&value, len as u32),
                    "{base}: {got:?}"
                );
            }
            client
                .set_attribute(&link, "trusted.link", b"itself", ANY, false)
                .map_err(say)?;
            let names = client.list_attributes(&link, false, "").map_err(say)?;
            check!(names == ["trusted.link"], "{base}: {names:?}");
            let names = client.list_attributes(&link, true, "").map_err(say)?;
            check!(names == ["user.k"], "{base}: {names:?}");
            client
                .remove_attribute(&link, "trusted.link", false)
                .map_err(say)?;
            client
                .remove_attribute(&path, "user.k", false)
                .map_err(say)?;
            check!(list(&path) == Ok(Vec::new()), "{base}: it stayed");
            unlink(&link)?;
            unlink(&path)?;
        }
        long_ones(client).map_err(|what| format!("long: {what}"))
    })?;
    data.check_clean()
}

/// The longest value and the longest list there are, in parts.
fn long_ones(client: &Client) -> Result<(), String> {
    let say = |error: libmessenger::client::CallError| String::from(error.message());
    put("/tmp/f", b"")?;
    let value = pattern_bytes(3, 65536);
    client
        .set_attribute("/tmp/f", "user.k", &value, ANY, false)
        .map_err(say)?;
    let mut all = Vec::new();
    loop {
        let part = client
            .get_attribute("/tmp/f", "user.k", false, all.len() as u32)
            .map_err(say)?;
        check!(part.length == 65536, "a length of {}", part.length);
        if part.value.is_empty() {
            break;
        }
        all.extend_from_slice(&part.value);
    }
    check!(all == value, "{} bytes", all.len());
    let past = client
        .get_attribute("/tmp/f", "user.k", false, u32::MAX)
        .map_err(say)?;
    check!(
        past.value.is_empty() && past.length == 65536,
        "past the end"
    );
    check!(remove("/tmp/f", "user.k") == 0, "remove");
    let long = "n".repeat(240);
    let mut made = 0;
    while set("/tmp/f", &format!("user.{made:03}{long}"), b"") == 0 {
        made += 1;
    }
    let (mut names, mut answers) = (Vec::new(), 0);
    loop {
        let after = names.last().map_or("", String::as_str);
        let part = client
            .list_attributes("/tmp/f", false, after)
            .map_err(say)?;
        if part.is_empty() {
            break;
        }
        names.extend(part);
        answers += 1;
    }
    check!(
        names.len() == made && answers > 2 && names.is_sorted(),
        "{} of {made} names in {answers} answers",
        names.len()
    );
    unlink("/tmp/f")
}

pub fn refusals() -> Result<(), String> {
    let data = Data::new(0)?;
    with_services(|client| {
        put("/data/f", b"")?;
        give("/data/f", "user.k", b"v")?;
        let set = |name: &str, value: &[u8], mode| {
            code(client.set_attribute("/data/f", name, value, mode, false))
        };
        let create = wire::ATTRIBUTE_MODE_CREATE;
        let replace = wire::ATTRIBUTE_MODE_REPLACE;
        let long = "n".repeat(300);
        let cases = [
            ("there", set("user.k", b"", create), EEXIST),
            ("not there", set("user.l", b"", replace), ENODATA),
            ("mode", set("user.k", b"", 3), EINVAL),
            ("namespace", set("nobody.k", b"", ANY), EOPNOTSUPP),
            ("name", set("user.", b"", ANY), EINVAL),
            ("NUL", set("user.a\0b", b"", ANY), EINVAL),
            ("long name", set(&format!("user.{long}"), b"", ANY), 36),
            ("long value", set("user.k", &vec![0; 65537], ANY), E2BIG),
            ("no room", set("user.k", &[0; 2000], ANY), ENOSPC),
            (
                "get",
                code(client.get_attribute("/data/f", "user.l", false, 0)),
                ENODATA,
            ),
            (
                "remove",
                code(client.remove_attribute("/data/f", "user.l", false)),
                ENODATA,
            ),
            (
                "missing",
                code(client.list_attributes("/data/none", false, "")),
                ENOENT,
            ),
            (
                "relative",
                code(client.list_attributes("data/f", false, "")),
                EINVAL,
            ),
        ];
        for (what, got, want) in cases {
            check!(got == want, "{what} gave {got}, not {want}");
        }
        check!(get("/data/f", "user.k") == Ok(b"v".to_vec()), "changed");
        unlink("/data/f")
    })?;
    data.check_clean()
}

pub fn as_its_caller() -> Result<(), String> {
    let data = Data::new(0)?;
    with_services(|client| {
        for base in BASES {
            let path = format!("{base}/f");
            put(&path, b"")?;
            chmod(&path, 0o644)?;
            for name in ["user.k", "trusted.k", "security.k"] {
                give(&path, name, b"v")?;
            }
            as_user(BOB);
            let set = |name| code(client.set_attribute(&path, name, b"w", ANY, false));
            let got = [set("user.k"), set("trusted.k"), set("security.k")];
            check!(got == [EACCES, EPERM, EPERM], "{base}: {got:?}");
            let remove = |name| code(client.remove_attribute(&path, name, false));
            let got = [remove("user.k"), remove("trusted.k"), remove("security.k")];
            check!(got == [EACCES, EPERM, EPERM], "{base}: {got:?}");
            let read = |name| code(client.get_attribute(&path, name, false, 0));
            let got = [read("user.k"), read("trusted.k"), read("security.k")];
            check!(got == [0, ENODATA, 0], "{base}: {got:?}");
            let names = client
                .list_attributes(&path, false, "")
                .map_err(|e| format!("{e:?}"))?;
            check!(
                names.len() == 2 && !names.iter().any(|name| name == "trusted.k"),
                "{base}: {names:?}"
            );
            as_user(Cred::ROOT);
            unlink(&path)?;
        }
        Ok(())
    })?;
    data.check_clean()
}
