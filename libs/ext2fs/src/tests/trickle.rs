//! A streaming writer trickles its data back (`cache/trickle.rs`) instead of
//! meeting the dirty limit and writing half the cache inside one call, and a
//! crash anywhere in such a stream still keeps the documented semantics.

use std::sync::Arc;

use super::cache_crash::{image_at, judge, Recorder};
use super::journal::journaled;
use super::*;
use crate::{CacheConfig, Owner};

/// Bytes per write: a small installer chunk.
const CHUNK: usize = 8 * 1024;
/// Cache blocks: a dirty limit of 128, trickling from 32.
const BLOCKS: usize = 256;

/// Create `path` and write `bytes` of `tag` into it, [`CHUNK`] at a time,
/// calling `after` with the volume after every write.
fn stream(fs: &Ext2, path: &str, tag: u8, bytes: usize, after: &mut dyn FnMut(&Ext2)) {
    fs.create(path, 0o644, Owner::ROOT).expect("create");
    let chunk = std::vec![tag; CHUNK];
    let mut at = 0;
    while at < bytes {
        let len = CHUNK.min(bytes - at);
        assert_eq!(fs.write(path, at as u64, &chunk[..len]), Ok(len));
        at += len;
        after(fs);
    }
}

/// Every write leaves the dirty set under the limit without a full
/// writeback, trickling instead; the file reads back whole after a flush.
fn streams_without_a_full_writeback(io: &MemIo, fs: &Ext2, label: &str) {
    let bytes = 1 << 20;
    // The first change marks the volume dirty on the disk (a writeback).
    fs.mkdir("/warm", 0o755, Owner::ROOT).expect("mkdir");
    let before = fs.cache_stats().expect("cached").writebacks;
    let mut writes = 0;
    stream(fs, "/stream", 7, bytes, &mut |fs| {
        writes += 1;
        let stats = fs.cache_stats().expect("cached");
        assert_eq!(
            stats.writebacks, before,
            "{label}: write {writes} waited for a full writeback: {stats:?}"
        );
        assert!(
            stats.dirty < BLOCKS / 2,
            "{label}: write {writes} let the dirty set reach the limit: {stats:?}"
        );
    });
    let stats = fs.cache_stats().expect("cached");
    assert!(stats.trickled > 0, "{label}: nothing trickled: {stats:?}");
    fs.flush().expect("flush");
    let mut back = std::vec![0u8; bytes];
    assert_eq!(fs.read("/stream", 0, &mut back), Ok(bytes));
    assert!(back.iter().all(|&byte| byte == 7), "{label}: bytes differ");
    assert!(fsck(&io.snapshot()).is_empty(), "{label}: not clean");
}

#[test]
fn a_stream_trickles_instead_of_meeting_the_dirty_limit() {
    for block_size in BLOCK_SIZES {
        let io = formatted(4 << 20, block_size);
        let fs = open_cached(&io, BLOCKS);
        streams_without_a_full_writeback(&io, &fs, &std::format!("plain {block_size}"));
    }
}

#[test]
fn a_journaled_stream_trickles_its_data() {
    for block_size in BLOCK_SIZES {
        let io = journaled(4 << 20, block_size);
        let fs = open_cached(&io, BLOCKS);
        assert!(fs.has_journal());
        streams_without_a_full_writeback(&io, &fs, &std::format!("journaled {block_size}"));
    }
}

/// Blocks reused while still cached clean (a deleted file's, after the
/// commit that freed them) turn dirty on a cache hit: those count too, so
/// the stream still trickles and the dirty set never passes the limit.
#[test]
fn reused_cached_blocks_trickle_and_respect_the_limit() {
    let bytes = 1536 * 1024;
    let io = formatted(8 << 20, 1024);
    // 2048 blocks: the old file stays cached; dirty limit 1024.
    let fs = open_cached(&io, 2048);
    stream(&fs, "/old", 1, bytes, &mut |_| {});
    fs.flush().unwrap();
    fs.unlink("/old").unwrap();
    fs.flush().unwrap();
    // The first change after a flush marks the volume dirty (a writeback).
    fs.mkdir("/warm", 0o755, Owner::ROOT).unwrap();
    let before = fs.cache_stats().unwrap();
    stream(&fs, "/new", 2, bytes, &mut |fs| {
        let stats = fs.cache_stats().unwrap();
        assert!(
            stats.dirty < 1024,
            "the dirty set passed the limit: {stats:?}"
        );
        assert_eq!(stats.writebacks, before.writebacks, "{stats:?}");
    });
    let stats = fs.cache_stats().unwrap();
    assert!(
        stats.hits > before.hits + 1000,
        "the blocks were not reused: {stats:?}"
    );
    assert!(
        stats.trickled > before.trickled,
        "nothing trickled: {stats:?}"
    );
    fs.flush().unwrap();
    assert!(fsck(&io.snapshot()).is_empty());
}

/// A cache configured without trickling (the kernel's provider disks)
/// writes nothing early: the stream meets the dirty limit instead.
#[test]
fn a_cache_told_not_to_trickle_does_not() {
    let io = formatted(4 << 20, 1024);
    let mut config = CacheConfig::heap(BLOCKS);
    config.trickle = false;
    let fs = Ext2::open_cached(Box::new(io.clone()), clock, config).unwrap();
    stream(&fs, "/stream", 4, 600_000, &mut |_| {});
    let stats = fs.cache_stats().unwrap();
    assert_eq!(stats.trickled, 0, "{stats:?}");
    assert!(stats.writebacks > 1, "{stats:?}");
}

/// Over fragmented free space the fresh blocks are scattered: a trickle
/// still makes a few requests, not one per block.
#[test]
fn a_trickle_over_scattered_blocks_stays_a_few_requests() {
    // 512 inodes; 400 one-block files, every other one deleted.
    let io = formatted(8 << 20, 1024);
    let fs = open_cached(&io, BLOCKS);
    for n in 0..400 {
        let path = std::format!("/small{n}");
        fs.create(&path, 0o644, Owner::ROOT).unwrap();
        assert_eq!(fs.write(&path, 0, &[5u8; 1000]), Ok(1000));
    }
    fs.flush().unwrap();
    for n in (0..400).step_by(2) {
        fs.unlink(&std::format!("/small{n}")).unwrap();
    }
    fs.flush().unwrap();
    let start = fs.cache_stats().unwrap();
    let mut last = (start.writebacks, io.write_calls());
    let mut checked = 0;
    stream(&fs, "/scattered", 6, 300_000, &mut |fs| {
        let stats = fs.cache_stats().unwrap();
        let calls = io.write_calls();
        if stats.writebacks == last.0 {
            // Four batches of four requests at most (`cache/trickle.rs`).
            assert!(
                calls - last.1 <= 16,
                "one write made {} requests: {stats:?}",
                calls - last.1
            );
            checked += 1;
        }
        last = (stats.writebacks, calls);
    });
    let stats = fs.cache_stats().unwrap();
    assert!(
        stats.trickled > start.trickled,
        "nothing trickled: {stats:?}"
    );
    assert!(checked > 0);
    fs.flush().unwrap();
    assert!(fsck(&io.snapshot()).is_empty());
}

/// Blocks that held one file's bytes are freed and streamed into by others
/// through a cache that trickles hard: whatever prefix of the writes reaches
/// the disk, no pointer lands ahead of its bytes (no file shows another's
/// tag) and the volume has only the documented, repairable damage.
#[test]
fn a_crash_during_a_trickled_stream_keeps_the_documented_semantics() {
    for (block_size, blocks) in [(1024, 16), (2048, 64), (4096, 32)] {
        let disk = formatted(2 << 20, block_size);
        let recorder = Recorder {
            disk: disk.clone(),
            block_size: block_size as usize,
            log: Arc::default(),
        };
        let config = CacheConfig::heap(blocks);
        let fs = Ext2::open_cached(Box::new(recorder.clone()), clock, config).unwrap();
        stream(&fs, "/old", 1, 500_000, &mut |_| {});
        fs.flush().unwrap();
        fs.unlink("/old").unwrap();
        fs.flush().unwrap();
        let base = disk.snapshot();
        let start = recorder.log.lock().unwrap().len();
        stream(&fs, "/new", 2, 400_000, &mut |_| {});
        fs.mkdir("/d", 0o755, Owner::ROOT).unwrap();
        stream(&fs, "/d/other", 3, 150_000, &mut |_| {});
        assert!(fs.cache_stats().unwrap().trickled > 0, "{block_size}");
        fs.flush().unwrap();
        drop(fs);
        let log = recorder.log.lock().unwrap()[start..].to_vec();
        let step = (log.len() / 120).max(1);
        for point in (0..=log.len()).step_by(step).chain([log.len()]) {
            judge(image_at(&base, &log, point), point);
        }
    }
}

/// A trickle runs only between operations: within one, a new data block or
/// indirect table still holds the zeros it was allocated with, and writing
/// it then would land zeros the inode reaches ahead of the real content.
/// Small writes cross into the single and double indirect ranges through a
/// cache that trickles a few blocks after every write; nothing the stream
/// writes is ever all zeros, and any prefix of it keeps the semantics.
#[test]
fn a_trickle_never_writes_a_block_its_operation_has_not_filled() {
    let disk = formatted(4 << 20, 1024);
    let recorder = Recorder {
        disk: disk.clone(),
        block_size: 1024,
        log: Arc::default(),
    };
    // Dirty limit 32, trickling from 8; a request per block: batches of
    // four, one for every two new blocks.
    let mut config = CacheConfig::heap(64);
    config.max_request = 1024;
    let fs = Ext2::open_cached(Box::new(recorder.clone()), clock, config).unwrap();
    fs.mkdir("/warm", 0o755, Owner::ROOT).unwrap();
    fs.flush().unwrap();
    let base = disk.snapshot();
    let start = recorder.log.lock().unwrap().len();
    let tag = std::vec![9u8; 3000];
    for n in 0..10 {
        let path = std::format!("/grow{n}");
        fs.create(&path, 0o644, Owner::ROOT).unwrap();
        let mut at = 0u64;
        while at < 300_000 {
            assert_eq!(fs.write(&path, at, &tag), Ok(tag.len()));
            at += tag.len() as u64;
            // Under the dirty limit: only trickles and barriers write.
            let stats = fs.cache_stats().unwrap();
            assert!(stats.dirty < 32, "the dirty limit was met: {stats:?}");
        }
    }
    let stats = fs.cache_stats().unwrap();
    assert!(stats.trickled > 0, "nothing trickled: {stats:?}");
    let log = recorder.log.lock().unwrap()[start..].to_vec();
    for (lba, bytes) in &log {
        assert!(
            bytes.iter().any(|&b| b != 0),
            "sector {lba} went to the disk still all zeros"
        );
    }
    fs.flush().unwrap();
    drop(fs);
    let log = recorder.log.lock().unwrap()[start..].to_vec();
    for point in 0..=log.len() {
        judge(image_at(&base, &log, point), point);
    }
}

/// A trickle whose request fails does not fail the write, and no trickle
/// runs again (no request per write against a dying disk) until a full
/// writeback succeeds.
#[test]
fn a_failed_trickle_waits_for_a_good_writeback() {
    let io = formatted(4 << 20, 1024);
    let fs = open_cached(&io, BLOCKS);
    fs.mkdir("/warm", 0o755, Owner::ROOT).unwrap();
    fs.create("/s", 0o644, Owner::ROOT).unwrap();
    let chunk = std::vec![4u8; 2048];
    let mut at = 0u64;
    let mut write = |fs: &Ext2| {
        assert_eq!(fs.write("/s", at, &chunk), Ok(chunk.len()));
        at += chunk.len() as u64;
    };
    while fs.cache_stats().unwrap().trickled == 0 {
        write(&fs);
    }
    io.fail_writes_after(0);
    io.fail_write_number(u64::MAX); // resets the call count
    for _ in 0..20 {
        write(&fs);
    }
    // One failed request, then none: the dirty set grows (under the limit).
    assert_eq!(io.write_calls(), 1, "{:?}", fs.cache_stats().unwrap());
    io.fail_writes_after(u64::MAX);
    fs.flush().expect_err("the failed trickle is reported");
    fs.flush().unwrap();
    let trickled = fs.cache_stats().unwrap().trickled;
    for _ in 0..40 {
        write(&fs);
    }
    assert!(
        fs.cache_stats().unwrap().trickled > trickled,
        "no trickle after the good writeback"
    );
}
