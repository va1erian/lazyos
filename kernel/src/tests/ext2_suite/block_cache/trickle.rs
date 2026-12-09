//! A streaming writer through the kernel's cache (`libs/ext2fs/src/cache/
//! trickle.rs`): the package installer's appends write their data back a
//! bounded batch at a time instead of meeting the dirty limit and writing
//! half the cache inside one call, which held the volume for 0.1 to 0.7 s
//! per hold on a fresh-volume boot.

use super::*;

/// Cache pages: a dirty limit of 128 blocks, trickling from 32.
const PAGES: usize = 256;
/// Bytes per write in the correctness test.
const CHUNK: usize = 8 * 1024;
/// Files streamed by the soak, and the most its model keeps on the volume.
const SOAK_FILES: u32 = 400;
const SOAK_KEEP: usize = 450_000;

/// Append `data` to `path` (made empty first) `chunk` bytes at a time,
/// calling `after` after every write.
fn stream(
    vfs: &mut Vfs,
    path: &str,
    data: &[u8],
    chunk: usize,
    after: &mut dyn FnMut(usize) -> Result<(), String>,
) -> Result<(), String> {
    match vfs.create(Id::ROOT, path, 0o644) {
        Ok(_) => {}
        Err(FsError::Exists) => vfs.truncate(Id::ROOT, path, 0).map_err(fs_error)?,
        Err(error) => return Err(fs_error(error)),
    }
    for (n, piece) in data.chunks(chunk.max(1)).enumerate() {
        let at = (n * chunk) as u64;
        let written = vfs.write(Id::ROOT, path, at, piece).map_err(fs_error)?;
        check!(written == piece.len(), "{path}: short write at {at}");
        after(n)?;
    }
    Ok(())
}

/// A 600 KiB stream in 8 KiB writes never waits for a full writeback and
/// never lets the dirty set reach the limit; it trickles instead, and the
/// file is whole after a sync and a reboot.
pub fn stream_trickles() -> Result<(), String> {
    task::register_kernel();
    let disk = formatted(0)?;
    let (fs, mut vfs) = cached(disk, PAGES)?;
    // The first change marks the volume dirty on the disk (a writeback).
    vfs.mkdir(Id::ROOT, "/warm", 0o755).map_err(fs_error)?;
    let before = fs.cache_stats().ok_or("no cache")?.writebacks;
    let data = pattern_bytes(11, 600 * 1024);
    stream(&mut vfs, "/stream", &data, CHUNK, &mut |n| {
        let stats = fs.cache_stats().ok_or("no cache")?;
        check!(
            stats.writebacks == before,
            "write {n} waited for a full writeback: {stats:?}"
        );
        check!(
            stats.dirty < PAGES / 2,
            "write {n} let the dirty set reach the limit: {stats:?}"
        );
        Ok(())
    })?;
    let stats = fs.cache_stats().ok_or("no cache")?;
    check!(stats.trickled > 0, "nothing trickled: {stats:?}");
    check!(read_file(&mut vfs, "/stream")? == data, "read-your-writes");
    fs.flush().map_err(fs_error)?;
    check_volume(disk, BLOCKS)?;
    let (_, _, mut after) = reboot_copy(disk)?;
    check!(
        read_file(&mut after, "/stream")? == data,
        "the stream after a reboot"
    );
    drop((fs, vfs, after));
    release(disk);
    release(pooled(1));
    Ok(())
}

/// Through a cache small enough to trickle and evict (the size
/// `read_your_writes_and_fsync` used before the trickle), every file reads
/// back what was written, before and after later files push it out; the
/// volume stays marked dirty until an `fsync` writes everything and marks it
/// clean, and a reboot keeps it all.
pub fn read_your_writes_through_a_trickle() -> Result<(), String> {
    task::register_kernel();
    let disk = formatted(0)?;
    let (fs, mut vfs) = cached(disk, PAGES)?;
    let files: Vec<(String, Vec<u8>)> = (0..12u32)
        .map(|n| (format!("/f{n}"), pattern_bytes(n, 1 + n as usize * 9_000)))
        .collect();
    for (path, data) in &files {
        stream(&mut vfs, path, data, CHUNK, &mut |_| Ok(()))?;
        check!(
            read_file(&mut vfs, path)? == *data,
            "{path}: read-your-writes"
        );
    }
    let stats = fs.cache_stats().ok_or("no cache")?;
    check!(stats.trickled > 0, "nothing trickled: {stats:?}");
    check!(stats.evictions > 0, "nothing was evicted: {stats:?}");
    for (path, data) in &files {
        check!(
            read_file(&mut vfs, path)? == *data,
            "{path}: read back later"
        );
    }
    check!(raw_state(disk) & 1 == 0, "the volume is marked dirty first");
    vfs.flush(Id::ROOT, "/f11").map_err(fs_error)?;
    check!(fs.dirty_blocks() == 0, "fsync wrote everything back");
    check!(raw_state(disk) & 1 == 1, "fsync marked the volume clean");
    check_volume(disk, BLOCKS)?;
    let (_, _, mut after) = reboot_copy(disk)?;
    for (path, data) in &files {
        check!(
            read_file(&mut after, path)? == *data,
            "{path} after a reboot"
        );
    }
    drop((fs, vfs, after));
    release(disk);
    release(pooled(1));
    Ok(())
}

/// A volume on a provider disk leaves its writeback to the deferred commit
/// (`fs/ext2/deferred.rs`): its writers trickle nothing.
pub fn provider_volume_does_not_trickle() -> Result<(), String> {
    task::register_kernel();
    let disk = formatted(0)?;
    let (fs, mut vfs) = super::deferred::deferred(disk)?;
    let data = pattern_bytes(12, 100 * 1024);
    stream(&mut vfs, "/stream", &data, CHUNK, &mut |_| Ok(()))?;
    let stats = fs.cache_stats().ok_or("no cache")?;
    check!(stats.trickled == 0, "a provider volume trickled: {stats:?}");
    check!(stats.dirty >= 100, "its writes left the cache: {stats:?}");
    fs.flush().map_err(fs_error)?;
    check_volume(disk, BLOCKS)?;
    drop((fs, vfs));
    release(disk);
    Ok(())
}

/// Soak: hundreds of files streamed in random chunks through a 32-page
/// cache that trickles almost every write, older files deleted to make room,
/// periodic writebacks and syncs mixed in. Every file reads back, the volume
/// checks clean along the way and after a remount.
pub fn soak_trickle_streams() -> Result<(), String> {
    task::register_kernel();
    let disk = formatted(0)?;
    let (fs, mut vfs) = cached(disk, 32)?;
    let mut rng = Rng(0x7121_C4E5);
    let mut kept: Vec<(String, Vec<u8>)> = Vec::new();
    for n in 0..SOAK_FILES {
        let path = format!("/t{}", n % 24);
        kept.retain(|(name, _)| *name != path);
        let data = pattern_bytes(rng.next(), 1 + rng.below(120_000) as usize);
        while kept.iter().map(|(_, d)| d.len()).sum::<usize>() + data.len() > SOAK_KEEP {
            let (gone, _) = kept.remove(0);
            vfs.unlink(Id::ROOT, &gone).map_err(fs_error)?;
        }
        let chunk = 1 + rng.below(16_000) as usize;
        stream(&mut vfs, &path, &data, chunk, &mut |_| Ok(()))?;
        check!(read_file(&mut vfs, &path)? == data, "{path} (file {n})");
        kept.push((path, data));
        match rng.below(16) {
            0 => fs.flush().map_err(fs_error)?,
            1 => vfs.writeback_all(rng.below(2) == 0).map_err(fs_error)?,
            _ => {}
        }
        if n % 100 == 99 {
            fs.flush().map_err(fs_error)?;
            check_volume(disk, BLOCKS).map_err(|e| format!("file {n}: {e}"))?;
        }
    }
    let stats = fs.cache_stats().ok_or("no cache")?;
    check!(stats.trickled > 0, "nothing trickled: {stats:?}");
    crate::trace::test!("bcache_soak_trickle_streams:INFO:{stats:?}");
    fs.flush().map_err(fs_error)?;
    drop((fs, vfs));
    check_volume(disk, BLOCKS)?;
    let (fs, mut vfs) = remount_disk(disk)?;
    for (path, data) in &kept {
        check!(
            read_file(&mut vfs, path)? == *data,
            "{path} after a remount"
        );
    }
    drop((fs, vfs));
    release(disk);
    Ok(())
}
