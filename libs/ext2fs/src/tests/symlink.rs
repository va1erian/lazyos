//! Symbolic links: the on-disk format (fast and slow), what creating, reading,
//! renaming, linking and removing one does, hostile images, the crash repair,
//! and power cuts at every write.

use std::format;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use fuzzkit::{for_seeds, Rng};

use super::cache_crash::{image_at, Recorder, FORBIDDEN};
use super::journal::{journaled, mount_and_settle};
use super::link_crash::{classify, Verdict};
use super::workload;
use super::*;
use crate::layout::*;
use crate::{BlockIo, CacheConfig, Ext2Error, FileKind, IoError, Owner, RepairReport, S_IFLNK};

const OWNER: Owner = Owner { uid: 7, gid: 8 };

fn target(len: usize) -> String {
    let mut text = String::from("/");
    while text.len() < len {
        text.push(char::from(b'a' + (text.len() % 26) as u8));
    }
    text
}

/// Every length either side of the inline limit and of the block's end reads
/// back, with ext2's own encoding; the volume passes the independent checker,
/// and removing the links gives every block and inode back.
#[test]
fn targets_of_every_length_round_trip() {
    for block_size in [1024u32, 2048, 4096] {
        let (io, fs) = fresh(4 << 20, block_size);
        let before = fs.statfs().unwrap();
        let longest = block_size as usize - 1;
        let lengths = [1, 58, 59, 60, 61, 300, longest - 1, longest];
        for len in lengths {
            let path = std::format!("/l{len}");
            let meta = fs.symlink(&path, &target(len), OWNER).unwrap();
            assert_eq!(meta.kind, FileKind::Symlink);
            assert_eq!(meta.mode, S_IFLNK | 0o777);
            assert_eq!((meta.uid, meta.gid, meta.nlink), (7, 8, 1));
            assert_eq!(meta.size, len as u64);
            assert_eq!(fs.read_link(&path).unwrap(), target(len));
            let inode = fs.read_inode(meta.ino as u32).unwrap();
            let sectors = if len < 60 { 0 } else { block_size / 512 };
            assert_eq!(le32(&inode, INO_BLOCKS), sectors, "{len}: i_blocks");
            let (_, kind) = fs.find_entry(ROOT_INO, &path[1..]).unwrap();
            assert_eq!(kind, FT_SYMLINK, "{len}: entry type");
        }
        fs.flush().unwrap();
        assert_clean(&io);
        let again = open(&io);
        for len in lengths {
            let path = std::format!("/l{len}");
            assert_eq!(again.read_link(&path).unwrap(), target(len));
            again.unlink(&path).unwrap();
        }
        let after = again.statfs().unwrap();
        assert_eq!(after.blocks_free, before.blocks_free);
        assert_eq!(after.files_free, before.files_free);
        again.flush().unwrap();
        assert_clean(&io);
    }
}

#[test]
fn what_symlink_and_read_link_refuse() {
    let (io, fs) = fresh(2 << 20, 1024);
    fs.mkdir("/d", 0o755, OWNER).unwrap();
    fs.write_file("/f", b"x", 0o644, 0, 0, 0).unwrap();
    let before = fs.statfs().unwrap();
    let cases = [
        ("/s", String::new(), Ext2Error::Invalid),
        ("/s", String::from("a\0b"), Ext2Error::Invalid),
        ("/s", target(1024), Ext2Error::NameTooLong),
        ("/f", target(5), Ext2Error::Exists),
        ("/d", target(5), Ext2Error::Exists),
        ("/", target(5), Ext2Error::Exists),
        ("/no/s", target(5), Ext2Error::NotFound),
        ("/f/s", target(5), Ext2Error::NotDir),
    ];
    for (path, text, want) in cases {
        assert_eq!(fs.symlink(path, &text, OWNER), Err(want), "{path}");
    }
    let wide = Owner {
        uid: 1 << 16,
        gid: 0,
    };
    assert_eq!(fs.symlink("/s", "t", wide), Err(Ext2Error::Invalid));
    assert_eq!(fs.statfs().unwrap(), before, "a refusal kept something");
    assert_eq!(fs.read_link("/f"), Err(Ext2Error::Invalid));
    assert_eq!(fs.read_link("/d"), Err(Ext2Error::Invalid));
    assert_eq!(fs.read_link("/s"), Err(Ext2Error::NotFound));
    drop(fs);
    assert_clean(&io);
}

/// No operation of the library goes through a link: not to the file it names,
/// and not to anything below a directory it names.
#[test]
fn nothing_follows_a_link() {
    let (io, fs) = fresh(2 << 20, 1024);
    fs.mkdir("/d", 0o755, OWNER).unwrap();
    fs.write_file("/d/f", b"data", 0o644, 0, 0, 0).unwrap();
    fs.symlink("/to_f", "/d/f", OWNER).unwrap();
    fs.symlink("/to_d", "/d", OWNER).unwrap();
    assert!(fs.read("/to_f", 0, &mut [0u8; 4]).is_err());
    assert!(fs.write("/to_f", 0, b"evil").is_err());
    assert!(fs.truncate("/to_f", 0).is_err());
    assert!(fs.write_file("/to_f", b"evil", 0o644, 0, 0, 0).is_err());
    assert_eq!(fs.lookup("/to_d/f"), Err(Ext2Error::NotDir));
    assert_eq!(fs.readdir("/to_d"), Err(Ext2Error::NotDir));
    assert!(fs.create("/to_d/g", 0o644, OWNER).is_err());
    assert!(fs.unlink("/to_d/f").is_err());
    assert_eq!(fs.rmdir("/to_d"), Err(Ext2Error::NotDir));
    assert_eq!(fs.mkdir_p("/to_d/x", 0o755, 0, 0), Err(Ext2Error::NotDir));
    // Removing a tree removes a link in it, not the tree it names.
    fs.mkdir("/t", 0o755, OWNER).unwrap();
    fs.symlink("/t/out", "/d", OWNER).unwrap();
    fs.remove_tree("/t").unwrap();
    assert_eq!(fs.read_file("/d/f").unwrap(), b"data");
    fs.flush().unwrap();
    assert_clean(&io);
}

/// A link moves, is replaced and is hard-linked as itself, its entries keeping
/// their type; a directory neither replaces one nor is replaced by one.
#[test]
fn renames_and_hard_links_act_on_the_link() {
    let (io, fs) = fresh(2 << 20, 1024);
    let before = fs.statfs().unwrap().blocks_free;
    fs.symlink("/fast", "somewhere", OWNER).unwrap();
    fs.symlink("/slow", &target(200), OWNER).unwrap();
    fs.write_file("/f", b"x", 0o644, 0, 0, 0).unwrap();
    fs.mkdir("/d", 0o755, OWNER).unwrap();
    fs.link("/fast", "/d/fast2").unwrap();
    assert_eq!(fs.lookup("/fast").unwrap().nlink, 2);
    let listed = fs.readdir("/d").unwrap();
    assert_eq!(listed[0].kind, FileKind::Symlink);
    assert_eq!(fs.rename("/slow", "/d"), Err(Ext2Error::IsDir));
    assert_eq!(fs.rename("/d", "/slow"), Err(Ext2Error::NotDir));
    fs.rename("/slow", "/f").unwrap(); // a link over a file
    assert_eq!(fs.read_link("/f").unwrap(), target(200));
    assert_eq!(fs.find_entry(ROOT_INO, "f").unwrap().1, FT_SYMLINK);
    fs.write_file("/g", b"file", 0o644, 0, 0, 0).unwrap();
    fs.rename("/g", "/f").unwrap(); // a file over a link
    assert_eq!(fs.read_file("/f").unwrap(), b"file");
    assert_eq!(fs.find_entry(ROOT_INO, "f").unwrap().1, FT_REGULAR);
    fs.flush().unwrap();
    assert_clean(&io);
    fs.unlink("/fast").unwrap();
    assert_eq!(fs.read_link("/d/fast2").unwrap(), "somewhere");
    fs.remove_tree("/d").unwrap();
    fs.unlink("/f").unwrap();
    assert_eq!(fs.statfs().unwrap().blocks_free, before);
    fs.flush().unwrap();
    assert_clean(&io);
}

/// What an image may claim about a link: no length, block or text it holds
/// yields more than an error, and removing it frees nothing of anyone else's.
#[test]
fn a_hostile_link_is_an_error() {
    type Edit = fn(&mut [u8; INODE_CORE_SIZE]);
    let edits: [(&str, usize, Edit); 8] = [
        ("empty", 9, |i| put32(i, INO_SIZE, 0)),
        ("past the slots", 9, |i| put32(i, INO_SIZE, 60)),
        ("huge", 9, |i| put32(i, INO_SIZE, u32::MAX)),
        ("a NUL", 9, |i| i[INO_BLOCK + 2] = 0),
        ("not UTF-8", 9, |i| i[INO_BLOCK] = 0xff),
        ("no block", 200, |i| put32(i, INO_BLOCK, 0)),
        ("a wild block", 200, |i| put32(i, INO_BLOCK, u32::MAX)),
        ("past the block", 200, |i| put32(i, INO_SIZE, 1024)),
    ];
    for (what, len, edit) in edits {
        let (_, fs) = fresh(2 << 20, 1024);
        fs.write_file("/f", &[9; 5000], 0o644, 0, 0, 0).unwrap();
        fs.symlink("/l", &target(len), OWNER).unwrap();
        let ino = fs.lookup("/l").unwrap().ino as u32;
        let mut inode = fs.read_inode(ino).unwrap();
        edit(&mut inode);
        fs.write_inode(ino, &inode).unwrap();
        assert!(fs.read_link("/l").is_err(), "{what}: read back");
        let _ = fs.unlink("/l");
        assert_eq!(fs.read_file("/f").unwrap(), [9; 5000], "{what}");
    }
}

/// Links whose entry never landed go to `/lost+found` whole and as links; a
/// volume holding links is otherwise left alone.
#[test]
fn the_repair_keeps_links() {
    let (io, fs) = fresh(2 << 20, 1024);
    fs.symlink("/kept", &target(500), OWNER).unwrap();
    let mut lost = Vec::new();
    for (name, len) in [("fast", 9), ("slow", 300)] {
        let path = std::format!("/{name}");
        let ino = fs.symlink(&path, &target(len), OWNER).unwrap().ino as u32;
        let mut root = fs.read_inode(ROOT_INO).unwrap();
        fs.remove_entry(ROOT_INO, &mut root, name).unwrap();
        lost.push((ino, len));
    }
    let report = fs.repair().unwrap();
    assert_eq!(report.lost_found.count, 2);
    for (ino, len) in lost {
        let path = std::format!("/lost+found/#{ino}");
        assert_eq!(fs.read_link(&path).unwrap(), target(len));
    }
    fs.flush().unwrap();
    drop(fs);
    assert_clean(&io);
    assert_eq!(open(&io).repair(), Ok(RepairReport::default()));
}

/// Creates, renames, replacements and removals of links, cut at random writes:
/// uncached, a cut only leaks; cached, it leaves nothing the block cache's
/// documented crash semantics forbid; journaled with room for an operation, it
/// replays to a clean volume. A link that survives a
/// cut of a journaled volume has its whole target.
#[test]
fn random_link_sequences_survive_power_cuts() {
    let mut case = 0;
    for_seeds("random_link_sequences_survive_power_cuts", |_, rng| {
        case += 1;
        if case <= workload::cases(40) {
            cut_random_sequence(rng);
        }
    });
}

fn cut_random_sequence(rng: &mut Rng) {
    let mode = rng.below(3); // uncached, cached, journaled
    let disk = match mode {
        2 => journaled(2 << 20, 1024),
        _ => formatted(2 << 20, 1024),
    };
    let recorder = Recorder {
        disk: disk.clone(),
        block_size: 1024,
        log: Arc::default(),
    };
    let io = Box::new(recorder.clone());
    let fs = match mode {
        0 => Ext2::open(io, clock).unwrap(),
        _ => Ext2::open_cached(io, clock, CacheConfig::heap(64)).unwrap(),
    };
    fs.mkdir("/a", 0o755, OWNER).unwrap();
    fs.flush().unwrap();
    let base = disk.snapshot();
    let start = recorder.log.lock().unwrap().len();
    for _ in 0..rng.range(8, 40) {
        let name =
            |rng: &mut Rng| std::format!("{}/n{}", ["", "/a"][rng.below(2) as usize], rng.below(4));
        let (from, to) = (name(rng), name(rng));
        // Errors (missing and taken names) are part of the mix. The length
        // names the target, so a survivor can be checked against it.
        let _ = match rng.below(8) {
            0..=2 => fs
                .symlink(&from, &target(1 + rng.below(400) as usize), OWNER)
                .map(drop),
            3 => fs.write_file(&from, &[5; 1500], 0o644, 0, 0, 0).map(drop),
            4 => fs.link(&from, &to),
            5 => fs.unlink(&from),
            _ => fs.rename(&from, &to),
        };
        if rng.one_in(6) {
            fs.writeback().unwrap();
        }
    }
    drop(fs);
    let log = recorder.log.lock().unwrap()[start..].to_vec();
    for _ in 0..24 {
        let point = rng.below(log.len() as u64 + 1) as usize;
        let mut image = image_at(&base, &log, point);
        if mode == 2 {
            image = mount_and_settle(image).0;
        }
        let what = std::format!("mode {mode}, cut after write {point} of {}", log.len());
        match classify(&image) {
            Verdict::Clean => {}
            Verdict::Leak if mode != 2 => {}
            // Cached without a journal, an entry may land ahead of the inode
            // it names, for a link as for a file (`cache_crash.rs`).
            Verdict::TooLow(why) if mode == 1 && !FORBIDDEN.iter().any(|bad| why.contains(bad)) => {
            }
            verdict => panic!("{what}: {verdict:?} {:?}", fsck(&image)),
        }
        if mode == 2 {
            check_targets(&open(&MemIo::from_bytes(image)), &what);
        }
    }
}

/// Every link on `fs` reads back a target [`target`] makes.
fn check_targets(fs: &Ext2, what: &str) {
    for dir in ["", "/a"] {
        let Ok(entries) = fs.readdir(if dir.is_empty() { "/" } else { dir }) else {
            continue;
        };
        for entry in entries.iter().filter(|e| e.kind == FileKind::Symlink) {
            let path = std::format!("{dir}/{}", entry.name);
            let text = fs
                .read_link(&path)
                .unwrap_or_else(|e| panic!("{what}: {path}: {e:?}"));
            assert_eq!(text, target(text.len()), "{what}: {path}");
        }
    }
}

/// A disk whose write number `fail` (counted from 1) is refused, once.
struct Refusing {
    io: MemIo,
    left: Arc<AtomicUsize>,
}

impl BlockIo for Refusing {
    fn sector_count(&self) -> u64 {
        self.io.sector_count()
    }
    fn read_sectors(&self, lba: u64, buf: &mut [u8]) -> Result<(), IoError> {
        self.io.read_sectors(lba, buf)
    }
    fn write_sectors(&self, lba: u64, buf: &[u8]) -> Result<(), IoError> {
        match self.left.load(Ordering::Relaxed) {
            0 => {}
            1 => {
                self.left.store(0, Ordering::Relaxed);
                return Err(IoError::Failed);
            }
            left => self.left.store(left - 1, Ordering::Relaxed),
        }
        self.io.write_sectors(lba, buf)
    }
    fn flush(&self) -> Result<(), IoError> {
        self.io.flush()
    }
    fn is_writable(&self) -> bool {
        self.io.is_writable()
    }
}

/// Whichever single write of making a name fails, no name is left on an inode
/// that was given back: the name is there and works, or it is not there.
#[test]
fn a_refused_write_leaves_no_name_on_a_free_inode() {
    type Make = fn(&Ext2) -> Result<(), Ext2Error>;
    let makes: [(&str, Make); 4] = [
        ("symlink", |fs| {
            fs.symlink("/d/new", &target(100), OWNER).map(drop)
        }),
        ("create", |fs| fs.create("/d/new", 0o644, OWNER).map(drop)),
        ("mkdir", |fs| fs.mkdir("/d/new", 0o755, OWNER).map(drop)),
        ("link", |fs| fs.link("/old", "/d/new")),
    ];
    // With room in the directory's block, and with none: the entry then goes
    // in a new block, which the directory's inode publishes.
    for ((what, make), full) in makes.iter().flat_map(|make| [(make, false), (make, true)]) {
        let mut refused = 0;
        for fail in 1.. {
            let (io, fs) = fresh(4 << 20, 1024);
            fs.mkdir("/d", 0o755, OWNER).unwrap();
            fs.create("/old", 0o644, OWNER).unwrap();
            for n in 0..if full { 4 } else { 0 } {
                let name = format!("/d/{n}{}", "x".repeat(239));
                fs.create(&name, 0o644, OWNER).unwrap();
            }
            drop(fs);
            let left = Arc::new(AtomicUsize::new(0));
            let device = Refusing {
                io: io.clone(),
                left: left.clone(),
            };
            let fs = Ext2::open(Box::new(device), clock).unwrap();
            left.store(fail, Ordering::Relaxed);
            let made = make(&fs);
            if left.swap(0, Ordering::Relaxed) != 0 {
                assert!(made.is_ok(), "{what}: failed with no write refused");
                break;
            }
            refused += 1;
            assert_eq!(
                fs.lookup("/d/new").is_ok(),
                made.is_ok(),
                "{what}, write {fail}: {made:?}"
            );
            drop(fs);
            let bad: Vec<_> = fsck(&io.snapshot())
                .into_iter()
                .filter(|problem| FORBIDDEN.iter().any(|text| problem.contains(text)))
                .collect();
            assert!(bad.is_empty(), "{what}, write {fail}: {bad:#?}");
        }
        assert!(refused >= 3, "{what} made only {refused} writes");
    }
}

/// A name refused for want of space leaks no block, also when the directory
/// had just got its first pointer table.
#[test]
fn no_space_for_a_name_leaks_nothing() {
    type Make = fn(&Ext2) -> Result<(), Ext2Error>;
    let makes: [Make; 3] = [
        |fs| fs.create("/d/new", 0o644, OWNER).map(drop),
        |fs| fs.mkdir("/d/new", 0o755, OWNER).map(drop),
        |fs| fs.symlink("/d/new", &target(100), OWNER).map(drop),
    ];
    for (free, make) in (0..6).flat_map(|free| makes.map(|make| (free, make))) {
        let (io, fs) = fresh(4 << 20, 1024);
        fs.mkdir("/d", 0o755, OWNER).unwrap();
        // Twelve full blocks: four names in the first with its dots, and in
        // each of the others, whose 32 bytes left take a short one.
        for n in 0..48 {
            let name = format!("/d/{n:02}{}", "x".repeat(238));
            fs.create(&name, 0o644, OWNER).unwrap();
        }
        for n in 0..11 {
            let name = format!("/d/{n:02}{}", "y".repeat(22));
            fs.create(&name, 0o644, OWNER).unwrap();
        }
        assert_eq!(fs.lookup("/d").unwrap().size, 12 * 1024);
        fs.create("/fill", 0o644, OWNER).unwrap();
        fs.create("/spare", 0o644, OWNER).unwrap();
        fs.write("/spare", 0, &[1; 1024 * 6][..free * 1024])
            .unwrap();
        let mut offset = 0;
        while let Ok(n) = fs.write("/fill", offset, &[7; 1024]) {
            offset += n as u64;
        }
        fs.unlink("/spare").unwrap();
        let made = make(&fs);
        assert_eq!(fs.lookup("/d/new").is_ok(), made.is_ok(), "{free} free");
        fs.flush().unwrap();
        drop(fs);
        let problems = fsck(&io.snapshot());
        assert!(problems.is_empty(), "{free} free: {made:?}: {problems:#?}");
    }
}
