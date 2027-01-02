//! Extended attributes: the on-disk format, what reading, changing and
//! deleting do with the block, shared blocks, attributes kept inside an inode,
//! hostile images and the crash repair. Power cuts are in `xattr_crash.rs`.

use std::format;

use super::*;
use crate::layout::*;
use crate::{Ext2Error, Owner, RepairReport, XattrMode, ORPHAN_PREFIX};

const OWNER: Owner = Owner { uid: 7, gid: 8 };

fn set(fs: &Ext2, path: &str, name: &str, value: &[u8]) -> Result<(), Ext2Error> {
    fs.set_xattr(path, name, value, XattrMode::Any)
}

fn names(fs: &Ext2, path: &str) -> Vec<String> {
    let mut names = fs.list_xattrs(path).unwrap();
    names.sort();
    names
}

/// The attribute block of `path`.
fn block_of(fs: &Ext2, path: &str) -> u32 {
    let ino = fs.lookup(path).unwrap().ino as u32;
    le32(&fs.read_inode(ino).unwrap(), INO_FILE_ACL)
}

/// Every kind of node, with attributes of every length, in each block size:
/// what was written reads back after a remount, the independent checker
/// accepts the blocks, and deleting the nodes gives them all back.
#[test]
fn attributes_round_trip_on_every_node() {
    for block_size in BLOCK_SIZES {
        let (io, fs) = fresh(4 << 20, block_size);
        let before = fs.statfs().unwrap();
        fs.write_file("/f", &[1; 20_000], 0o644, 7, 8, 0).unwrap();
        fs.mkdir("/d", 0o755, OWNER).unwrap();
        fs.symlink("/fast", "somewhere", OWNER).unwrap();
        fs.symlink("/slow", &"x".repeat(200), OWNER).unwrap();
        fs.mkfifo("/p", 0o600, OWNER).unwrap();
        let paths = ["/f", "/d", "/fast", "/slow", "/p"];
        let value = |len: usize| -> Vec<u8> { (0..len).map(|i| (i * 7 + len) as u8).collect() };
        let all = [
            ("user.empty", 0),
            ("user.a", 1),
            ("user.b", 5),
            ("security.test", 64),
            ("trusted.test", 101),
            ("user.a-longer-name.with.dots", 255),
        ];
        for path in paths {
            for (name, len) in all {
                set(&fs, path, name, &value(len)).unwrap();
            }
        }
        fs.flush().unwrap();
        assert_clean(&io);
        let again = open(&io);
        for path in paths {
            for (name, len) in all {
                assert_eq!(again.get_xattr(path, name).unwrap(), value(len), "{path}");
            }
            let mut want: Vec<_> = all.iter().map(|(name, _)| String::from(*name)).collect();
            want.sort();
            assert_eq!(names(&again, path), want);
        }
        assert_eq!(again.read_link("/fast").unwrap(), "somewhere");
        assert_eq!(again.read_link("/slow").unwrap(), "x".repeat(200));
        assert_eq!(again.read_file("/f").unwrap(), [1; 20_000]);
        for path in ["/f", "/fast", "/slow", "/p"] {
            again.unlink(path).unwrap();
        }
        again.rmdir("/d").unwrap();
        let after = again.statfs().unwrap();
        assert_eq!(after.blocks_free, before.blocks_free);
        assert_eq!(after.files_free, before.files_free);
        again.flush().unwrap();
        assert_clean(&io);
    }
}

#[test]
fn modes_changes_and_removal() {
    let (io, fs) = fresh(2 << 20, 1024);
    fs.create("/f", 0o644, OWNER).unwrap();
    let free = fs.statfs().unwrap().blocks_free;
    let mode = |mode, value: &[u8]| fs.set_xattr("/f", "user.k", value, mode);
    assert_eq!(
        mode(XattrMode::Replace, b"1"),
        Err(Ext2Error::NoAttribute),
        "nothing to replace"
    );
    mode(XattrMode::Create, b"1").unwrap();
    assert_eq!(mode(XattrMode::Create, b"2"), Err(Ext2Error::Exists));
    mode(XattrMode::Replace, b"three").unwrap();
    assert_eq!(fs.get_xattr("/f", "user.k").unwrap(), b"three");
    set(&fs, "/f", "user.other", b"x").unwrap();
    assert_eq!(fs.statfs().unwrap().blocks_free, free - 1, "one block");
    fs.remove_xattr("/f", "user.k").unwrap();
    assert_eq!(fs.remove_xattr("/f", "user.k"), Err(Ext2Error::NoAttribute));
    assert_eq!(fs.get_xattr("/f", "user.k"), Err(Ext2Error::NoAttribute));
    assert_eq!(names(&fs, "/f"), ["user.other"]);
    fs.remove_xattr("/f", "user.other").unwrap();
    assert_eq!(block_of(&fs, "/f"), 0, "the last one leaves no block");
    assert_eq!(fs.statfs().unwrap().blocks_free, free);
    fs.flush().unwrap();
    assert_clean(&io);
}

#[test]
fn what_is_refused() {
    let (io, fs) = fresh(2 << 20, 1024);
    fs.create("/f", 0o644, OWNER).unwrap();
    let long = format!("user.{}", "n".repeat(251));
    let cases = [
        ("user.", Ext2Error::Invalid),
        ("user.a\0b", Ext2Error::Invalid),
        ("", Ext2Error::NotSupported),
        ("user", Ext2Error::NotSupported),
        ("nobody.x", Ext2Error::NotSupported),
        ("system.posix_acl_access", Ext2Error::NotSupported),
        (long.as_str(), Ext2Error::NameTooLong),
    ];
    for (name, want) in cases {
        assert_eq!(set(&fs, "/f", name, b"v"), Err(want), "set {name}");
        assert_eq!(fs.get_xattr("/f", name), Err(want), "get {name}");
        assert_eq!(fs.remove_xattr("/f", name), Err(want), "remove {name}");
    }
    assert_eq!(set(&fs, "/no", "user.k", b"v"), Err(Ext2Error::NotFound));
    assert_eq!(fs.list_xattrs("/no"), Err(Ext2Error::NotFound));
    assert_eq!(block_of(&fs, "/f"), 0);
    // The longest name there may be is fine.
    set(&fs, "/f", &long[..255], b"v").unwrap();
    assert_eq!(names(&fs, "/f"), [&long[..255]]);
    fs.flush().unwrap();
    assert_clean(&io);
}

/// A set that outgrows its block is refused whole, and leaves what was there.
#[test]
fn a_full_block_keeps_what_it_has() {
    for block_size in BLOCK_SIZES {
        let (io, fs) = fresh(2 << 20, block_size);
        fs.create("/f", 0o644, OWNER).unwrap();
        // The header, one entry and the end mark leave this much for a value.
        let most = block_size as usize - 32 - 4 - 16 - 4;
        assert_eq!(
            set(&fs, "/f", "user.k", &std::vec![1; most + 1]),
            Err(Ext2Error::NoSpace)
        );
        set(&fs, "/f", "user.k", &std::vec![2; most]).unwrap();
        let free = fs.statfs().unwrap().blocks_free;
        assert_eq!(set(&fs, "/f", "user.j", b""), Err(Ext2Error::NoSpace));
        assert_eq!(fs.get_xattr("/f", "user.k").unwrap(), std::vec![2; most]);
        assert_eq!(fs.statfs().unwrap().blocks_free, free);
        fs.flush().unwrap();
        assert_clean(&io);
    }
}

/// On a volume with no block left an attribute can still be changed and
/// removed, though no file can get its first one.
#[test]
fn a_full_volume_still_gives_attributes_up() {
    for cached in [false, true] {
        let io = formatted(1 << 20, 1024);
        let fs = match cached {
            true => open_cached(&io, 64),
            false => open(&io),
        };
        fs.create("/f", 0o644, OWNER).unwrap();
        fs.create("/g", 0o644, OWNER).unwrap();
        set(&fs, "/f", "user.a", b"1").unwrap();
        set(&fs, "/f", "user.b", b"2").unwrap();
        fs.create("/fill", 0o644, OWNER).unwrap();
        let mut at = 0;
        while let Ok(done @ 1..) = fs.write("/fill", at, &[9; 1024]) {
            at += done as u64;
        }
        assert_eq!(fs.statfs().unwrap().blocks_free, 0);
        assert_eq!(set(&fs, "/g", "user.a", b"1"), Err(Ext2Error::NoSpace));
        set(&fs, "/f", "user.b", b"changed").unwrap();
        fs.remove_xattr("/f", "user.a").unwrap();
        assert_eq!(fs.get_xattr("/f", "user.b").unwrap(), b"changed");
        fs.remove_xattr("/f", "user.b").unwrap();
        assert_eq!(fs.statfs().unwrap().blocks_free, 1);
        fs.flush().unwrap();
        assert_clean(&io);
    }
}

/// The attributes are the file's: every name of it has them, a rename keeps
/// them, and they go with the last name however it goes.
#[test]
fn attributes_follow_the_inode() {
    let (io, fs) = fresh(2 << 20, 1024);
    let free = fs.statfs().unwrap().blocks_free;
    fs.create("/a", 0o644, OWNER).unwrap();
    set(&fs, "/a", "user.k", b"v").unwrap();
    fs.link("/a", "/b").unwrap();
    fs.rename("/a", "/c").unwrap();
    fs.unlink("/b").unwrap();
    fs.write("/c", 0, &[3; 30_000]).unwrap();
    fs.truncate("/c", 0).unwrap();
    assert_eq!(fs.get_xattr("/c", "user.k").unwrap(), b"v");
    fs.flush().unwrap();
    assert_clean(&io);
    // Replaced by another file, which has none.
    fs.create("/new", 0o644, OWNER).unwrap();
    fs.rename("/new", "/c").unwrap();
    assert_eq!(names(&fs, "/c"), [""; 0]);
    assert_eq!(fs.statfs().unwrap().blocks_free, free);
    // Unlinked while open, deleted at the last close.
    let parked = format!("/{ORPHAN_PREFIX}1");
    set(&fs, "/c", "user.k", b"v").unwrap();
    fs.rename("/c", &parked).unwrap();
    fs.unlink_parked(&parked).unwrap();
    // A directory replaced by another one.
    for dir in ["/d", "/e"] {
        fs.mkdir(dir, 0o755, OWNER).unwrap();
        set(&fs, dir, "user.k", dir.as_bytes()).unwrap();
    }
    fs.rename("/d", "/e").unwrap();
    assert_eq!(fs.get_xattr("/e", "user.k").unwrap(), b"/d");
    fs.rmdir("/e").unwrap();
    assert_eq!(fs.statfs().unwrap().blocks_free, free);
    fs.flush().unwrap();
    assert_clean(&io);
}

/// Linux may let two inodes share a block: a change copies it, and only the
/// last owner frees it, whichever way the owners go.
#[test]
fn a_shared_block_is_copied_and_counted() {
    for last in 0..3 {
        let (io, fs) = fresh(2 << 20, 1024);
        let free = fs.statfs().unwrap().blocks_free;
        fs.create("/a", 0o644, OWNER).unwrap();
        let parked = format!("/{ORPHAN_PREFIX}1");
        fs.create(&parked, 0o644, OWNER).unwrap();
        fs.create("/c", 0o644, OWNER).unwrap();
        set(&fs, "/a", "user.k", b"shared").unwrap();
        let block = block_of(&fs, "/a");
        for path in [parked.as_str(), "/c"] {
            let ino = fs.lookup(path).unwrap().ino as u32;
            let mut inode = fs.read_inode(ino).unwrap();
            put32(&mut inode, INO_FILE_ACL, block);
            put32(&mut inode, INO_BLOCKS, 2);
            fs.write_inode(ino, &inode).unwrap();
        }
        let mut raw = [0u8; 1024];
        fs.read_block(u64::from(block), &mut raw).unwrap();
        put32(&mut raw, 4, 3);
        fs.write_block(u64::from(block), &raw).unwrap();
        assert!(fs.repair().is_err(), "sharing is not repaired");

        let gone = |which: usize| match which {
            0 => fs.unlink("/a").unwrap(),
            1 => fs.unlink_parked(&parked).unwrap(),
            _ => {
                set(&fs, "/c", "user.own", b"1").unwrap();
                assert_ne!(block_of(&fs, "/c"), block);
                assert_eq!(names(&fs, "/c"), ["user.k", "user.own"]);
            }
        };
        for turn in 1..3 {
            gone((last + turn) % 3);
            assert_eq!(fs.attribute_sharers(block), Some(3 - turn as u32));
        }
        gone(last);
        if last != 2 {
            fs.unlink("/c").unwrap();
        } else {
            fs.remove_xattr("/c", "user.k").unwrap();
            fs.unlink("/c").unwrap();
        }
        assert_eq!(fs.statfs().unwrap().blocks_free, free, "last {last}");
        fs.flush().unwrap();
        assert_clean(&io);
    }
}

/// A volume from before this library knew of attributes says it has them
/// before the first is there, on the disk too.
#[test]
fn an_older_volume_learns_of_attributes() {
    let clear = |io: &MemIo| {
        io.with_bytes(|image| put32(&mut image[1024..2048], SB_FEATURE_COMPAT, 0));
    };
    for cached in [false, true] {
        let io = formatted(2 << 20, 1024);
        clear(&io);
        let fs = match cached {
            true => open_cached(&io, 64),
            false => open(&io),
        };
        fs.create("/f", 0o644, OWNER).unwrap();
        set(&fs, "/f", "user.k", b"v").unwrap();
        let now = le32(&io.snapshot()[1024..], SB_FEATURE_COMPAT);
        assert_eq!(now, FEATURE_COMPAT_EXT_ATTR, "cached {cached}");
        fs.flush().unwrap();
        assert_clean(&io);
    }
}

/// Whatever an attribute block claims, reading it gives its contents or an
/// error, and deleting the file frees nobody else's block.
#[test]
fn a_hostile_block_is_an_error() {
    type Edit = fn(&mut [u8]);
    let edits: [(&str, Edit); 10] = [
        ("no magic", |b| put32(b, 0, 0)),
        ("no owner", |b| put32(b, 4, 0)),
        ("two blocks", |b| put32(b, 8, 2)),
        ("a name off the end", |b| {
            b[32..].fill(0);
            for at in (32..1000).step_by(272) {
                b[at] = 0xff;
                b[at + 1] = 1;
            }
        }),
        ("a value off the end", |b| put16(b, 34, 1023)),
        ("a huge value", |b| put32(b, 40, u32::MAX)),
        ("a value elsewhere", |b| put32(b, 36, 5)),
        ("no end", |b| {
            // Entries without a name or a value, right to the end.
            for at in (32..1024).step_by(16) {
                b[at..at + 16].fill(0);
                b[at + 1] = 1;
            }
        }),
        ("values many times over", |b| {
            for at in (32..1000).step_by(16) {
                b[at..at + 16].fill(0);
                b[at + 1] = 1;
                put32(b, at + 8, 900);
            }
        }),
        ("noise", |b| b[4..].fill(0xa5)),
    ];
    for (what, edit) in edits {
        let (_, fs) = fresh(2 << 20, 1024);
        fs.write_file("/other", &[9; 5000], 0o644, 0, 0, 0).unwrap();
        fs.create("/f", 0o644, OWNER).unwrap();
        set(&fs, "/f", "user.key", &[1; 40]).unwrap();
        let block = u64::from(block_of(&fs, "/f"));
        let mut raw = [0u8; 1024];
        fs.read_block(block, &mut raw).unwrap();
        edit(&mut raw);
        fs.write_block(block, &raw).unwrap();
        assert!(fs.get_xattr("/f", "user.key").is_err(), "{what}: read");
        assert!(set(&fs, "/f", "user.x", b"1").is_err(), "{what}: changed");
        assert!(fs.list_xattrs("/f").is_err(), "{what}: listed");
        fs.unlink("/f").unwrap();
        assert_eq!(fs.read_file("/other").unwrap(), [9; 5000], "{what}");
    }
    // A pointer that leads to somebody's data, to metadata or nowhere.
    for wild in [0xffff_ffff, 1, 3, 5000] {
        let (_, fs) = fresh(2 << 20, 1024);
        fs.write_file("/other", &[9; 5000], 0o644, 0, 0, 0).unwrap();
        let ino = fs.create("/f", 0o644, OWNER).unwrap().ino as u32;
        let free = fs.statfs().unwrap().blocks_free;
        let mut inode = fs.read_inode(ino).unwrap();
        let data = fs.mapped_block("/other", 0).unwrap();
        put32(
            &mut inode,
            INO_FILE_ACL,
            if wild == 5000 { data } else { wild },
        );
        fs.write_inode(ino, &inode).unwrap();
        assert!(fs.list_xattrs("/f").is_err());
        assert!(fs.repair().is_err(), "{wild}: repaired");
        fs.unlink("/f").unwrap();
        assert_eq!(fs.statfs().unwrap().blocks_free, free);
        assert_eq!(fs.read_file("/other").unwrap(), [9; 5000]);
    }
}

/// What another system keeps in the block survives our changes, unseen.
#[test]
fn foreign_attributes_are_kept() {
    let (io, fs) = fresh(2 << 20, 1024);
    fs.create("/f", 0o644, OWNER).unwrap();
    set(&fs, "/f", "user.k", b"acl").unwrap();
    let block = u64::from(block_of(&fs, "/f"));
    let mut raw = [0u8; 1024];
    fs.read_block(block, &mut raw).unwrap();
    raw[33] = 2; // the number of `system.posix_acl_access`
    fs.write_block(block, &raw).unwrap();
    assert_eq!(names(&fs, "/f"), [""; 0]);
    set(&fs, "/f", "user.k", b"mine").unwrap();
    fs.remove_xattr("/f", "user.k").unwrap();
    assert_ne!(block_of(&fs, "/f"), 0, "the foreign one is still there");
    fs.flush().unwrap();
    assert_clean(&io);
}

/// The crash repair claims the blocks, keeps a lost file's attributes, and
/// finds nothing to do on a sound volume.
#[test]
fn the_repair_keeps_attributes() {
    let (io, fs) = fresh(2 << 20, 1024);
    fs.write_file("/kept", b"data", 0o644, 0, 0, 0).unwrap();
    set(&fs, "/kept", "user.k", b"kept").unwrap();
    fs.write_file("/lost", b"data", 0o644, 0, 0, 0).unwrap();
    let ino = fs.lookup("/lost").unwrap().ino;
    set(&fs, "/lost", "user.k", b"lost").unwrap();
    fs.create("/empty", 0o644, OWNER).unwrap();
    set(&fs, "/empty", "user.k", b"gone").unwrap();
    assert!(fs.repair().unwrap().is_empty(), "a sound volume");
    let mut root = fs.read_inode(ROOT_INO).unwrap();
    fs.remove_entry(ROOT_INO, &mut root, "lost").unwrap();
    fs.remove_entry(ROOT_INO, &mut root, "empty").unwrap();
    fs.repair().unwrap();
    let path = format!("/lost+found/#{ino}");
    assert_eq!(fs.get_xattr(&path, "user.k").unwrap(), b"lost");
    assert_eq!(fs.get_xattr("/kept", "user.k").unwrap(), b"kept");
    fs.flush().unwrap();
    drop(fs);
    assert_clean(&io);
    assert_eq!(open(&io).repair(), Ok(RepairReport::default()));
}

/// A volume with 256-byte inodes, made from one of ours: the same table holds
/// half as many.
fn wide() -> MemIo {
    let io = formatted(2 << 20, 1024);
    io.with_bytes(|image| {
        let sb = 1024;
        let per_group = le32(image, sb + SB_INODES_PER_GROUP);
        let half = per_group / 2;
        assert_eq!(le32(image, sb + SB_INODES_COUNT), per_group, "one group");
        let at = |block: usize| block * 1024;
        let bitmap = at(le32(image, at(2) + GD_INODE_BITMAP) as usize);
        let table = at(le32(image, at(2) + GD_INODE_TABLE) as usize);
        for local in (1..half as usize).rev() {
            let old = table + local * 128;
            image.copy_within(old..old + 128, table + local * 256);
            image[table + local * 256 - 128..table + local * 256].fill(0);
        }
        for bit in half..per_group {
            image[bitmap + bit as usize / 8] |= 1 << (bit % 8);
        }
        let free = le32(image, sb + SB_FREE_INODES) - half;
        put32(image, sb + SB_FREE_INODES, free);
        put16(image, at(2) + GD_FREE_INODES, free as u16);
        put32(image, sb + SB_INODES_COUNT, half);
        put32(image, sb + SB_INODES_PER_GROUP, half);
        put16(image, sb + SB_INODE_SIZE, 256);
    });
    assert_clean(&io);
    io
}

/// Attributes ext4 keeps in an inode's second half are not half-listed, and
/// a file that gets the inode next does not get them.
#[test]
fn attributes_inside_an_inode() {
    let io = wide();
    let fs = open(&io);
    fs.create("/f", 0o644, OWNER).unwrap();
    set(&fs, "/f", "user.k", b"v").unwrap();
    assert_eq!(fs.get_xattr("/f", "user.k").unwrap(), b"v");
    let ino = fs.create("/g", 0o644, OWNER).unwrap().ino as u32;
    fs.flush().unwrap();
    assert_clean(&io);
    drop(fs);
    let table = le32(&io.snapshot(), 2 * 1024 + GD_INODE_TABLE) as usize * 1024;
    let tail = table + (ino as usize - 1) * 256 + 128;
    io.with_bytes(|image| {
        put16(image, tail, 28);
        put32(image, tail + 28, 0xEA02_0000);
    });
    let fs = open(&io);
    assert_eq!(fs.list_xattrs("/g"), Err(Ext2Error::NotSupported));
    assert_eq!(fs.get_xattr("/g", "user.k"), Err(Ext2Error::NotSupported));
    assert_eq!(set(&fs, "/g", "user.k", b"v"), Err(Ext2Error::NotSupported));
    fs.unlink("/g").unwrap();
    assert_eq!(fs.create("/h", 0o644, OWNER).unwrap().ino as u32, ino);
    assert_eq!(names(&fs, "/h"), [""; 0]);
    fs.flush().unwrap();
    assert!(io.snapshot()[tail..tail + 128]
        .iter()
        .all(|&byte| byte == 0));
    assert_clean(&io);
}
