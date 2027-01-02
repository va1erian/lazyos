//! Where attributes live, what they cost and where they end.

use super::*;
use crate::fs::overlay::Overlay;
use crate::fs::ramfs::{RamFs, Usage};
use crate::fs::vfs::{Filesystem, FsError, SetAttr, XattrMode};

const SYS_LINK: u64 = 86;
const MODE: XattrMode = XattrMode::Any;
/// What the ramfs charges beside a name and a value.
const OVERHEAD: usize = 64;

/// Every name of a file has its attributes, writing leaves them, a file put in
/// its place has none, and they go with the last name.
pub fn follows_the_file() -> Result<(), String> {
    let data = Data::new(0)?;
    let before = (free_space()?, tmp_usage()?);
    for base in BASES {
        let at = |name: &str| format!("{base}/{name}");
        let two = |nr, from: &str, to: &str| {
            let (from, to) = (cstr(&at(from)), cstr(&at(to)));
            syscall(nr, from.as_ptr() as u64, to.as_ptr() as u64, 0, 0)
        };
        put(&at("a"), b"1")?;
        give(&at("a"), "user.k", b"v")?;
        check!(two(SYS_LINK, "a", "b") == 0, "{base}: link");
        give(&at("b"), "user.l", b"w")?;
        put(&at("a"), b"written anew")?;
        unlink(&at("a"))?;
        check!(list(&at("b")).map(|names| names.len()) == Ok(2), "{base}");
        put(&at("new"), b"2")?;
        check!(two(SYS_RENAME, "new", "b") == 0, "{base}: rename");
        check!(list(&at("b")) == Ok(Vec::new()), "{base}: inherited");
        unlink(&at("b"))?;
    }
    let after = (free_space()?, tmp_usage()?);
    check!(after == before, "{before:?} -> {after:?}");
    data.check_clean()
}

/// ext2 keeps one block for all of a file's: a set that does not fit changes
/// nothing.
pub fn full_block() -> Result<(), String> {
    let data = Data::new(0)?;
    put("/data/f", b"")?;
    let got = set("/data/f", "user.k", &[1; 1024]);
    check!(got == errno(ENOSPC), "a block's worth: {got:#x}");
    give("/data/f", "user.k", &[1; 900])?;
    let before = free_space()?;
    check!(
        set("/data/f", "user.l", &[2; 200]) == errno(ENOSPC),
        "a second one"
    );
    check!(
        set("/data/f", "user.k", &[2; 1000]) == errno(ENOSPC),
        "a longer one"
    );
    check!(get("/data/f", "user.k") == Ok(vec![1; 900]), "changed");
    check!(free_space()? == before, "a block went");
    unlink("/data/f")?;
    data.check_clean()
}

/// The bytes are charged to the owner like a file's, move with `chown`, are
/// refused over a cap, and come back.
pub fn ramfs_charges() -> Result<(), String> {
    let ram = RamFs::with_limits(8192, 16);
    let (alice, bob) = (Id::new(1001, 1001), Id::new(1002, 1002));
    let usage = |bytes, nodes| Usage { bytes, nodes };
    ram.create("f", 0o644, alice).map_err(fs_error)?;
    ram.write("f", 0, &[1; 100]).map_err(fs_error)?;
    let held = ram.usage_of(1001).bytes;
    ram.set_xattr("f", "user.k", &[1; 1000], MODE)
        .map_err(fs_error)?;
    let with = held + OVERHEAD + 6 + 1000;
    check!(
        ram.usage_of(1001) == usage(with, 1),
        "{:?}",
        ram.usage_of(1001)
    );
    // Alice may hold 4096 bytes; a refusal leaves the old value.
    for got in [
        ram.set_xattr("f", "user.k", &[2; 4000], MODE),
        ram.set_xattr("f", "user.l", &[2; 3000], MODE),
    ] {
        check!(got == Err(FsError::NoSpace), "{got:?}");
    }
    check!(
        ram.get_xattr("f", "user.k") == Ok(vec![1; 1000]),
        "the old value"
    );
    check!(
        ram.usage_of(1001) == usage(with, 1),
        "a refusal was charged"
    );
    // Nor do they leave room that is not there.
    check!(
        ram.write("f", 100, &[3; 3500]) == Err(FsError::NoSpace),
        "the file grew over the cap"
    );
    ram.set_xattr("f", "user.k", &[1; 10], MODE)
        .map_err(fs_error)?;
    let with = held + OVERHEAD + 16;
    check!(ram.usage_of(1001) == usage(with, 1), "a shorter value");
    let to_bob = SetAttr {
        uid: Some(bob.uid),
        gid: Some(bob.gid),
        ..SetAttr::default()
    };
    ram.setattr("f", &to_bob).map_err(fs_error)?;
    check!(
        ram.usage_of(1001) == usage(0, 0) && ram.usage_of(1002) == usage(with, 1),
        "chown: {:?}, {:?}",
        ram.usage_of(1001),
        ram.usage_of(1002)
    );
    ram.remove_xattr("f", "user.k").map_err(fs_error)?;
    check!(ram.usage_of(1002) == usage(held, 1), "after a removal");
    ram.set_xattr("f", "user.k", &[1; 10], MODE)
        .map_err(fs_error)?;
    ram.unlink("f").map_err(fs_error)?;
    check!(ram.usage_of(1002) == usage(0, 0), "after the unlink");
    check!(ram.stored_bytes() == 0, "{} stored", ram.stored_bytes());
    Ok(())
}

/// One node takes the longest value Linux has, and not much more.
pub fn ramfs_node_limit() -> Result<(), String> {
    let ram = RamFs::with_limits(1 << 20, 16);
    ram.create("f", 0o644, Id::ROOT).map_err(fs_error)?;
    ram.set_xattr("f", "user.k", &vec![1; 65536], MODE)
        .map_err(fs_error)?;
    let mut count = 0;
    let end = loop {
        match ram.set_xattr("f", &format!("user.{count}"), b"", MODE) {
            Ok(()) => count += 1,
            Err(error) => break error,
        }
        check!(count < 100, "no end");
    };
    check!(end == FsError::NoSpace && count > 40, "{end:?}, {count}");
    ram.remove_xattr("f", "user.k").map_err(fs_error)?;
    while ram
        .set_xattr("f", &format!("user.{count}"), b"", MODE)
        .is_ok()
    {
        count += 1;
    }
    let names = ram.list_xattrs("f").map_err(fs_error)?;
    let bytes: usize = names.iter().map(|name| name.len() + 1).sum();
    check!(names.len() == count && bytes <= 65536, "{count}: {bytes}");
    ram.unlink("f").map_err(fs_error)?;
    check!(ram.stored_bytes() == 0, "{} stored", ram.stored_bytes());
    Ok(())
}

/// A filesystem without them lists none and takes none, whole: an overlay
/// does not copy a file up for an attribute it cannot keep.
pub fn overlay_has_none() -> Result<(), String> {
    let base = RamFs::new();
    base.create("f", 0o644, Id::ROOT).map_err(fs_error)?;
    let overlay = Overlay::new(Arc::new(base));
    let got = overlay.set_xattr("f", "user.k", b"v", MODE);
    check!(got == Err(FsError::NotSupported), "{got:?}");
    let got = overlay.list_xattrs("f");
    check!(got == Ok(Vec::new()), "{got:?}");
    Ok(())
}
