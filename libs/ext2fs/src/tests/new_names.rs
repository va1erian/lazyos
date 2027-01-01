//! A directory block may reach the disk for one file's sake (`fsync`, a
//! barrier) while it names others made a moment ago. Their inodes go with it
//! (`cache/fresh.rs`): a power cut between two calls leaves each new file
//! whole or empty, never a name without an inode, which nothing could open,
//! write or replace until the volume is repaired.

use std::format;
use std::sync::Arc;
use std::vec::Vec;

use fuzzkit::for_seeds;

use super::cache_crash::Recorder;
use super::*;
use crate::{CacheConfig, FileKind, Owner};

fn volume(block_size: u32, blocks: usize) -> (MemIo, Ext2) {
    let disk = formatted(4 << 20, block_size);
    let recorder = Recorder {
        disk: disk.clone(),
        block_size: block_size as usize,
        log: Arc::default(),
    };
    let config = CacheConfig::heap(blocks);
    let fs = Ext2::open_cached(Box::new(recorder), clock, config).unwrap();
    (disk, fs)
}

/// The volume a power cut at this moment would leave.
fn cut(disk: &MemIo) -> Ext2 {
    let io = MemIo::from_bytes(disk.snapshot());
    Ext2::open(Box::new(io), clock).expect("a crashed image still mounts")
}

/// Every name in `dir` has an inode.
fn names_are_whole(fs: &Ext2, dir: &str, at: &str) {
    for entry in fs.readdir(dir).unwrap() {
        let path = format!("{}/{}", dir.trim_end_matches('/'), entry.name);
        let meta = fs.lookup(&path);
        assert!(meta.is_ok(), "{at}: {path} is {meta:?}");
        if meta.unwrap().kind == FileKind::Dir {
            names_are_whole(fs, &path, at);
        }
    }
}

#[test]
fn a_file_made_beside_a_synced_one_is_whole_or_empty() {
    for block_size in BLOCK_SIZES {
        let (disk, fs) = volume(block_size, 1024);
        fs.mkdir("/logs", 0o755, Owner::ROOT).unwrap();
        fs.flush().unwrap();
        // More than one block of inodes, so some share the synced file's.
        for n in 0..40 {
            fs.write_file(&format!("/logs/{n}"), &[7; 9000], 0o640, 3, 4, 1)
                .unwrap();
        }
        fs.symlink("/logs/short", "0", Owner::ROOT).unwrap();
        fs.symlink("/logs/long", &"x".repeat(300), Owner::ROOT)
            .unwrap();
        fs.mkfifo("/logs/fifo", 0o600, Owner::ROOT).unwrap();
        fs.write_file("/synced", &[8; 100], 0o644, 0, 0, 1).unwrap();
        let written = fs.cache_stats().unwrap().written;
        let synced = fs.open_file("/synced").unwrap();
        fs.sync_file(synced).unwrap();
        // The others' data is not written for it.
        let wrote = fs.cache_stats().unwrap().written - written;
        assert!(wrote < 40, "{block_size}: fsync wrote {wrote} blocks");

        let after = cut(&disk);
        names_are_whole(&after, "/", "after fsync");
        assert_eq!(after.read_file("/synced").unwrap(), [8; 100]);
        let meta = after.lookup("/logs/0").unwrap();
        assert_eq!((meta.size, meta.uid, meta.gid), (0, 3, 4));
        // What the cut left can be used: that is what `logd` does at boot.
        after.write("/logs/0", 0, b"again").unwrap();
        assert_eq!(after.read_file("/logs/0").unwrap(), b"again");
        assert_eq!(after.read_link("/logs/long").unwrap().len(), 300);
        // And the files themselves are as they were.
        fs.flush().unwrap();
        assert!(fsck(&disk.snapshot()).is_empty());
        for n in 0..40 {
            assert_eq!(
                cut(&disk).read_file(&format!("/logs/{n}")).unwrap(),
                [7; 9000]
            );
        }
    }
}

/// An empty slot is for an inode the disk has none of: a file a commit has
/// written keeps its contents whatever is synced beside it, also while the
/// commit is made in pieces.
#[test]
fn a_file_on_the_disk_is_never_emptied() {
    for pieces in 0..12 {
        let (disk, fs) = volume(1024, 1024);
        for n in 0..12 {
            fs.write_file(&format!("/a{n}"), &[5; 3000], 0o644, 0, 0, 1)
                .unwrap();
        }
        for _ in 0..pieces {
            let _ = fs.writeback_piece(&mut || true).unwrap();
        }
        // Changes inodes of the snapshot, and makes new ones beside them.
        fs.write("/a3", 3000, &[5; 500]).unwrap();
        fs.write_file("/new", &[6; 3000], 0o644, 0, 0, 1).unwrap();
        fs.write_file("/synced", &[8; 10], 0o644, 0, 0, 1).unwrap();
        let synced = fs.open_file("/synced").unwrap();
        fs.sync_file(synced).unwrap();
        names_are_whole(&cut(&disk), "/", "within the commit");
        while fs.commit_in_progress() {
            let _ = fs.writeback_piece(&mut || true).unwrap();
            names_are_whole(&cut(&disk), "/", "after a piece");
        }
        if pieces == 0 {
            fs.writeback().unwrap();
        }
        fs.write_file("/later", &[9; 10], 0o644, 0, 0, 1).unwrap();
        let later = fs.open_file("/later").unwrap();
        fs.sync_file(later).unwrap();
        let after = cut(&disk);
        names_are_whole(&after, "/", "after the commit");
        for n in 0..12 {
            let data = after.read_file(&format!("/a{n}")).unwrap();
            assert!(
                data.len() >= 3000 && data.iter().all(|&byte| byte == 5),
                "{pieces}: /a{n} has {} bytes",
                data.len()
            );
        }
    }
}

/// A number is taken before its inode is made, and a cache at its limit
/// writes everything back in between: the inode is still a new one.
#[test]
fn a_writeback_within_a_creation_changes_nothing() {
    for cache in 2..24 {
        let (disk, fs) = volume(1024, cache);
        for n in 0..12 {
            fs.symlink(&format!("/l{n}"), &"x".repeat(300), Owner::ROOT)
                .unwrap();
            fs.write_file("/other", &[1; 10], 0o644, 0, 0, 1).unwrap();
            let other = fs.open_file("/other").unwrap();
            fs.sync_file(other).unwrap();
            names_are_whole(&cut(&disk), "/", &format!("cache {cache}, link {n}"));
        }
    }
}

/// What has no name left is not written for one: a link that came and went
/// within a commit's time does not come back as a lost file.
#[test]
fn what_is_gone_is_not_written() {
    let replaced = |fs: &Ext2| {
        fs.write_file("/other", b"o", 0o644, 0, 0, 1).unwrap();
        fs.rename("/other", "/gone").unwrap();
    };
    let removed = |fs: &Ext2| fs.unlink("/gone").unwrap();
    let ways: [&dyn Fn(&Ext2); 2] = [&removed, &replaced];
    for remove in ways {
        let (disk, fs) = volume(1024, 1024);
        fs.symlink("/gone", "target", Owner::ROOT).unwrap();
        let ino = fs.lookup("/gone").unwrap().ino as u32;
        remove(&fs);
        let inode = cut(&disk).read_inode(ino).unwrap();
        assert!(inode.iter().all(|&byte| byte == 0), "it is on the disk");
    }
}

/// Random work with a power cut after every call.
#[test]
fn no_cut_between_calls_leaves_a_name_without_an_inode() {
    for_seeds("no_cut_between_calls_leaves_a_name", |seed, rng| {
        let block_size = BLOCK_SIZES[rng.below(3) as usize];
        let cache = [4, 16, 64, 1024][rng.below(4) as usize];
        let (disk, fs) = volume(block_size, cache);
        fs.mkdir("/d", 0o755, Owner::ROOT).unwrap();
        let mut made = 0;
        let names = ["/a", "/b", "/d/c", "/d/e", "/f", "/d/g"];
        for step in 0..60 {
            let one = names[rng.below(names.len() as u64) as usize];
            let two = names[rng.below(names.len() as u64) as usize];
            // Some of these fail (a name that is taken, or not there).
            match rng.below(9) {
                0 | 1 => {
                    let size = rng.below(9000) as usize;
                    let _ = fs.write_file(one, &std::vec![3; size], 0o644, 0, 0, 1);
                }
                2 => {
                    let _ = fs.unlink(one);
                }
                3 => {
                    let _ = fs.rename(one, two);
                }
                4 => {
                    let _ = fs.link(one, two);
                }
                5 => {
                    made += 1;
                    let _ = fs.mkdir(&format!("/d/dir{made}"), 0o755, Owner::ROOT);
                }
                6 => {
                    let target = "x".repeat([1, 300][rng.below(2) as usize]);
                    let _ = fs.symlink(one, &target, Owner::ROOT);
                }
                7 => {
                    let _ = fs.writeback_piece(&mut || true).unwrap();
                }
                _ => {
                    if let Ok(handle) = fs.open_file(one) {
                        fs.sync_file(handle).unwrap();
                    }
                }
            }
            names_are_whole(&cut(&disk), "/", &format!("seed {seed:#x}, step {step}"));
        }
        fs.flush().unwrap();
        let problems: Vec<_> = fsck(&disk.snapshot());
        assert!(problems.is_empty(), "{problems:?}");
    });
}
