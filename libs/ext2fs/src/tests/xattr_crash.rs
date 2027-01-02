//! Attributes under random use and power cuts: the volume agrees with a model
//! of it, and a cut leaves a file with its old attributes or its new ones.

use std::collections::BTreeMap;
use std::format;
use std::sync::Arc;

use fuzzkit::{for_seeds, Rng};

use super::cache_crash::{image_at, Recorder, FORBIDDEN};
use super::journal::{journaled, mount_and_settle};
use super::workload;
use super::*;
use crate::{CacheConfig, Ext2Error, Owner, XattrMode};

const FILES: [&str; 4] = ["/a", "/b", "/d", "/l"];
const NAMES: [&str; 5] = [
    "user.a",
    "user.b",
    "user.longer.name",
    "trusted.t",
    "security.s",
];

type Attributes = BTreeMap<&'static str, Vec<u8>>;

fn value(rng: &mut Rng) -> Vec<u8> {
    let len = match rng.below(4) {
        0 => 0,
        1 => rng.below(600) as usize,
        _ => rng.below(60) as usize,
    };
    (0..len).map(|i| (i as u8) ^ len as u8).collect()
}

/// One random change of one attribute, in the volume and in the model.
fn step(fs: &Ext2, model: &mut BTreeMap<&'static str, Attributes>, rng: &mut Rng) {
    let path = FILES[rng.below(FILES.len() as u64) as usize];
    let name = NAMES[rng.below(NAMES.len() as u64) as usize];
    let held = model.get_mut(path).expect("every file is in the model");
    if rng.one_in(3) {
        let want = held.remove(name).ok_or(Ext2Error::NoAttribute);
        assert_eq!(fs.remove_xattr(path, name), want.map(drop));
        return;
    }
    let value = value(rng);
    let mode = [XattrMode::Any, XattrMode::Create, XattrMode::Replace][rng.below(3) as usize];
    let want = match (mode, held.contains_key(name)) {
        (XattrMode::Create, true) => Err(Ext2Error::Exists),
        (XattrMode::Replace, false) => Err(Ext2Error::NoAttribute),
        _ => Ok(()),
    };
    match (fs.set_xattr(path, name, &value, mode), want) {
        (Ok(()), Ok(())) => drop(held.insert(name, value)),
        // The five together may be more than a 1 KiB block takes.
        (Err(Ext2Error::NoSpace), Ok(())) => {}
        (got, want) => assert_eq!(got, want, "{path} {name}"),
    }
}

fn attributes(fs: &Ext2, path: &str) -> Attributes {
    let listed = fs.list_xattrs(path).expect("list");
    listed
        .iter()
        .map(|name| {
            let known = NAMES.iter().find(|known| *known == name).expect("a name");
            (*known, fs.get_xattr(path, name).expect("get"))
        })
        .collect()
}

fn populate(fs: &Ext2) -> BTreeMap<&'static str, Attributes> {
    fs.write_file("/a", &[1; 3000], 0o644, 0, 0, 0).unwrap();
    fs.create("/b", 0o644, Owner::ROOT).unwrap();
    fs.mkdir("/d", 0o755, Owner::ROOT).unwrap();
    fs.symlink("/l", "elsewhere", Owner::ROOT).unwrap();
    FILES
        .iter()
        .map(|path| (*path, Attributes::new()))
        .collect()
}

#[test]
fn random_changes_match_a_model() {
    let mut case = 0;
    for_seeds("random_changes_match_a_model", |_, rng| {
        case += 1;
        if case > workload::cases(30) {
            return;
        }
        let io = match rng.below(2) {
            0 => formatted(2 << 20, 1024),
            _ => journaled(2 << 20, 1024),
        };
        let mut fs = open_cached(&io, 64);
        let mut model = populate(&fs);
        let free = {
            fs.flush().unwrap();
            fs.statfs().unwrap().blocks_free
        };
        for _ in 0..rng.range(20, 200) {
            step(&fs, &mut model, rng);
            if rng.one_in(40) {
                drop(fs);
                fs = open_cached(&io, 64);
            }
        }
        for (path, want) in &model {
            assert_eq!(attributes(&fs, path), *want, "{path}");
        }
        let blocks = model.values().filter(|held| !held.is_empty()).count();
        assert_eq!(fs.statfs().unwrap().blocks_free, free - blocks as u64);
        fs.flush().unwrap();
        assert_clean(&io);
    });
}

/// Cut at random writes, uncached, cached and journaled: each file has the
/// attributes it had after one of the changes so far, whole.
#[test]
fn a_power_cut_leaves_one_set_or_the_other() {
    let mut case = 0;
    for_seeds("a_power_cut_leaves_one_set_or_the_other", |_, rng| {
        case += 1;
        if case <= workload::cases(40) {
            cut_random_changes(rng);
        }
    });
}

fn cut_random_changes(rng: &mut Rng) {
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
    let mut model = populate(&fs);
    fs.flush().unwrap();
    let base = disk.snapshot();
    let start = recorder.log.lock().unwrap().len();
    let mut history = std::vec![model.clone()];
    for _ in 0..rng.range(8, 40) {
        step(&fs, &mut model, rng);
        history.push(model.clone());
        if rng.one_in(5) {
            fs.writeback().unwrap();
        }
        if rng.one_in(5) {
            fs.sync_file(fs.open_file("/b").unwrap()).unwrap();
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
        let what = format!("mode {mode}, cut after write {point} of {}", log.len());
        let problems = fsck(&image);
        let bad = |text: &String| {
            text.contains("attribute block") || FORBIDDEN.iter().any(|bad| text.contains(bad))
        };
        assert!(!problems.iter().any(bad), "{what}: {problems:#?}");
        assert!(mode != 2 || problems.is_empty(), "{what}: {problems:#?}");
        let after = MemIo::from_bytes(image);
        let fs = open(&after);
        for path in FILES {
            let found = attributes(&fs, path);
            assert!(
                history.iter().any(|then| then[path] == found),
                "{what}: {path} has {found:?}"
            );
        }
        // And the repair makes it a sound volume with the same attributes.
        let before: Vec<_> = FILES.iter().map(|path| attributes(&fs, path)).collect();
        fs.repair().unwrap_or_else(|why| panic!("{what}: {why:?}"));
        fs.flush().unwrap();
        for (path, before) in FILES.iter().zip(before) {
            assert_eq!(attributes(&fs, path), before, "{what}: {path} repaired");
        }
        assert_clean(&after);
    }
}

/// A file made and given attributes a moment ago goes to the disk empty when
/// another one is synced (`cache/fresh.rs`): without the attributes too, whose
/// block is not written then.
#[test]
fn another_files_sync_leaves_a_new_files_attributes_behind() {
    const NEW: [&str; 4] = ["/file", "/fifo", "/short", "/long"];
    let disk = formatted(2 << 20, 1024);
    let recorder = Recorder {
        disk: disk.clone(),
        block_size: 1024,
        log: Arc::default(),
    };
    let io = Box::new(recorder.clone());
    let fs = Ext2::open_cached(io, clock, CacheConfig::heap(64)).unwrap();
    // The blocks the attributes will get hold something else's bytes.
    fs.write_file("/old", &[0xA5; 40_000], 0o644, 0, 0, 0)
        .unwrap();
    fs.flush().unwrap();
    fs.unlink("/old").unwrap();
    fs.flush().unwrap();
    let base = disk.snapshot();
    let start = recorder.log.lock().unwrap().len();

    let long = "t".repeat(200);
    fs.write_file("/file", &[1; 3000], 0o644, 0, 0, 0).unwrap();
    fs.mkfifo("/fifo", 0o644, Owner::ROOT).unwrap();
    fs.symlink("/short", "elsewhere", Owner::ROOT).unwrap();
    fs.symlink("/long", &long, Owner::ROOT).unwrap();
    for path in NEW {
        fs.set_xattr(path, "trusted.t", b"value", XattrMode::Any)
            .unwrap();
    }
    fs.create("/other", 0o644, Owner::ROOT).unwrap();
    let other = fs.open_file("/other").unwrap();
    fs.sync_file(other).unwrap();
    let synced = recorder.log.lock().unwrap().len() - start;
    fs.flush().unwrap();
    drop(fs);
    assert_clean(&disk);

    let log = recorder.log.lock().unwrap()[start..].to_vec();
    let whole = Attributes::from([("trusted.t", b"value".to_vec())]);
    for point in 0..=log.len() {
        let after = MemIo::from_bytes(image_at(&base, &log, point));
        let fs = open(&after);
        fs.repair()
            .unwrap_or_else(|why| panic!("cut {point}: {why:?}"));
        for path in NEW {
            if fs.lookup(path).is_err() {
                assert!(point < synced, "cut {point}: {path} is gone");
                continue;
            }
            let found = attributes(&fs, path);
            assert!(
                found == whole || (found.is_empty() && point < log.len()),
                "cut {point}: {path} has {found:?}"
            );
        }
        for (path, target) in [("/short", "elsewhere"), ("/long", &long)] {
            if fs.lookup(path).is_ok() {
                assert_eq!(fs.read_link(path).as_deref(), Ok(target), "cut {point}");
            }
        }
        fs.flush().unwrap();
        assert_clean(&after);
    }
}
