//! What never follows a link: the native file calls and the VFS itself; and
//! the ramfs's bookkeeping of links.

use super::*;
use crate::fs::ramfs::{RamFs, Usage};
use crate::fs::vfs::{FileKind, FsError, MountFlags, MAX_LINKS_FOLLOWED};

/// A table with a directory, a file and links to both.
fn table() -> Result<(Vfs, Arc<RamFs>), String> {
    let fs = Arc::new(RamFs::with_limits(1 << 20, 64));
    let vfs = Vfs::new();
    vfs.mount("/", fs.clone(), MountFlags::default())
        .map_err(fs_error)?;
    vfs.set_umask(0);
    let id = Id::ROOT;
    vfs.mkdir(id, "/d", 0o777).map_err(fs_error)?;
    vfs.create(id, "/d/f", 0o666).map_err(fs_error)?;
    vfs.write(id, "/d/f", 0, b"kept").map_err(fs_error)?;
    vfs.symlink(id, "d", "/dl").map_err(fs_error)?;
    vfs.symlink(id, "d/f", "/fl").map_err(fs_error)?;
    Ok((vfs, fs))
}

/// The native calls meet a link as a thing of its own kind.
pub fn never_followed() -> Result<(), String> {
    const STAT: u64 = 15;
    const READDIR: u64 = 16;
    const WRITE_FILE: u64 = 17;
    const MKDIR: u64 = 18;
    const UNLINK: u64 = 19;
    const RENAME: u64 = 20;
    const CHMOD: u64 = 32;
    let data = Data::new(0)?;
    let native = |nr: u64, path: &str, a2: u64, a3: u64| {
        process::dispatch_for_test(nr, cstr(path).as_ptr() as u64, a2, a3)
    };
    let previous = crate::fs::install_native_for_test(table()?.0);
    let result = (|| {
        let mut out = [0u64; 2];
        let ret = native(STAT, "/fl", out.as_mut_ptr() as u64, 0);
        check!(
            ret == 0 && out == [3, 2],
            "stat of a link: {ret:#x} {out:?}"
        );
        let mut list = [0u8; 256];
        let got = native(READDIR, "/", list.as_mut_ptr() as u64, 256);
        check!(got <= 256, "readdir: {got:#x}");
        let text = String::from_utf8_lossy(&list[..got as usize]).into_owned();
        check!(
            text.lines()
                .any(|line| line.starts_with('l') && line.ends_with("fl")),
            "readdir lists {text:?}"
        );
        let bytes = b"X";
        let refused = [
            (
                "readdir",
                native(READDIR, "/dl", list.as_mut_ptr() as u64, 256),
            ),
            ("write", native(WRITE_FILE, "/fl", bytes.as_ptr() as u64, 1)),
            (
                "write below",
                native(WRITE_FILE, "/dl/f", bytes.as_ptr() as u64, 1),
            ),
            ("mkdir below", native(MKDIR, "/dl/new", 0, 0)),
            ("unlink below", native(UNLINK, "/dl/f", 0, 0)),
            ("chmod", native(CHMOD, "/fl", 0o600, 0)),
        ];
        for (what, got) in refused {
            check!(got == errno(ELOOP), "native {what} gave {got:#x}");
        }
        let to = cstr("/fl2");
        check!(native(RENAME, "/fl", to.as_ptr() as u64, 0) == 0, "rename");
        check!(native(UNLINK, "/fl2", 0, 0) == 0, "unlink of a link");
        let read = crate::fs::read("/d/f").ok_or("the target went")?;
        check!(read == b"kept", "the target changed: {read:?}");
        Ok(())
    })();
    crate::fs::restore_native_for_test(previous);
    result?;
    data.check_clean()
}

/// Every operation of the VFS on a path with a link in it, or at its end
/// where a file or directory is needed, is `ELOOP`.
pub fn vfs_never_follows() -> Result<(), String> {
    let (vfs, _) = table()?;
    let id = Id::ROOT;
    let mut buf = [0u8; 4];
    let outcomes = [
        ("stat below", vfs.stat(id, "/dl/f").err()),
        ("read", vfs.read_file(id, "/fl").err()),
        ("read below", vfs.read_file(id, "/dl/f").err()),
        ("read_at", vfs.read(id, "/fl", 0, &mut buf).err()),
        ("write", vfs.write(id, "/fl", 0, b"X").err()),
        ("truncate", vfs.truncate(id, "/fl", 0).err()),
        ("readdir", vfs.readdir(id, "/dl").err()),
        ("check", vfs.check(id, "/fl", 4).err()),
        ("create below", vfs.create(id, "/dl/n", 0o644).err()),
        ("mkdir below", vfs.mkdir(id, "/dl/n", 0o755).err()),
        ("unlink below", vfs.unlink(id, "/dl/f").err()),
        ("symlink below", vfs.symlink(id, "t", "/dl/n").err()),
        ("rename from below", vfs.rename(id, "/dl/f", "/n").err()),
        ("rename to below", vfs.rename(id, "/d/f", "/dl/n").err()),
        ("link from below", vfs.link(id, "/dl/f", "/n").err()),
    ];
    for (what, error) in outcomes {
        check!(error == Some(FsError::Loop), "{what}: {error:?}");
    }
    let own = vfs.stat(id, "/fl").map_err(fs_error)?;
    check!(own.kind == FileKind::Symlink, "stat of a link: {own:?}");
    check!(vfs.create(id, "/fl", 0o644).is_err(), "create over a link");
    check!(
        vfs.read_file(id, "/d/f").map_err(fs_error)? == b"kept",
        "the target changed"
    );
    check!(MAX_LINKS_FOLLOWED == 40, "Linux's limit");
    Ok(())
}

/// A ramfs link costs its maker a node and its target's bytes, and gives
/// both back.
pub fn ramfs_charges() -> Result<(), String> {
    let (vfs, fs) = table()?;
    let alice = Id::new(1000, 100);
    vfs.symlink(alice, "twelve-bytes", "/d/l")
        .map_err(fs_error)?;
    let holds = fs.usage_of(alice.uid);
    check!(
        holds
            == Usage {
                bytes: 12,
                nodes: 1
            },
        "charged {holds:?}"
    );
    vfs.unlink(alice, "/d/l").map_err(fs_error)?;
    check!(fs.usage_of(alice.uid) == Usage::default(), "kept a charge");
    // The caps hold for links as for files.
    let mut made = 0;
    let refused = loop {
        match vfs.symlink(alice, "t", &format!("/d/l{made}")) {
            Ok(_) => made += 1,
            Err(error) => break error,
        }
        check!(made <= 64, "links past the node cap");
    };
    check!(
        refused == FsError::NoSpace && made > 0,
        "{made}: {refused:?}"
    );
    for index in 0..made {
        vfs.unlink(alice, &format!("/d/l{index}"))
            .map_err(fs_error)?;
    }
    check!(fs.usage_of(alice.uid) == Usage::default(), "kept charges");
    Ok(())
}
