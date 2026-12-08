//! Vectored I/O on a provider disk (`block/provider/vectored.rs`): a run of
//! buffers is one request per bounce buffer's worth, not one per buffer; the
//! bytes cross segment and request boundaries intact; a failure part way
//! ends the run and leaves the read cache agreeing with the device; and a
//! soak of random vectored and plain I/O always matches the device.

use super::*;

fn served() -> u64 {
    with_fake(|fake| fake.served)
}

fn device_bytes(lba: u64, bytes: usize) -> Vec<u8> {
    let mut out = vec![0u8; bytes];
    with_fake(|fake| fake.data.read(lba as usize * SECTOR_SIZE, &mut out));
    out
}

/// Patterned segments of `sizes` sectors, back to back from `lba`.
fn segments(lba: u64, sizes: &[usize], seed: u8) -> Vec<Vec<u8>> {
    let mut at = lba;
    sizes
        .iter()
        .map(|&sectors| {
            let mut data = vec![0u8; sectors * SECTOR_SIZE];
            for sector in data.chunks_mut(SECTOR_SIZE) {
                pattern(at, seed, sector);
                at += 1;
            }
            data
        })
        .collect()
}

fn write_vectored(disk: &dyn BlockDevice, lba: u64, segs: &[Vec<u8>]) -> Result<(), BlockError> {
    let bufs: Vec<&[u8]> = segs.iter().map(|seg| seg.as_slice()).collect();
    disk.write_sectors_vectored(lba, &bufs)
}

/// Read `sizes` sectors per segment from `lba`, vectored; the concatenation.
fn read_vectored(disk: &dyn BlockDevice, lba: u64, sizes: &[usize]) -> Result<Vec<u8>, String> {
    let mut segs: Vec<Vec<u8>> = sizes.iter().map(|&s| vec![0u8; s * SECTOR_SIZE]).collect();
    let mut bufs: Vec<&mut [u8]> = segs.iter_mut().map(|seg| seg.as_mut_slice()).collect();
    disk.read_sectors_vectored(lba, &mut bufs)
        .map_err(|e| format!("vectored read {lba} {sizes:?}: {e:?}"))?;
    Ok(segs.concat())
}

/// Sixteen 4 KiB buffers are one 64 KiB request each way, a seventeenth
/// makes two; a large read bypasses (and does not fill) the read cache.
pub fn one_request_per_bounce() -> Result<(), String> {
    let disk = setup(Mode::Normal)?;
    let result = (|| {
        let sizes = [8usize; 16];
        let segs = segments(64, &sizes, 1);
        let before = served();
        write_vectored(disk, 64, &segs).map_err(|e| format!("write: {e:?}"))?;
        check!(
            served() == before + 1,
            "16 x 4 KiB took {} writes",
            served() - before
        );
        let last = with_fake(|fake| fake.last).ok_or("no request")?;
        check!(
            last.bytes == 64 * 1024 && last.lba == 64,
            "request {last:?}"
        );
        check!(
            device_bytes(64, 64 * 1024) == segs.concat(),
            "the device differs"
        );
        let before = served();
        let back = read_vectored(disk, 64, &sizes)?;
        check!(
            served() == before + 1,
            "16 x 4 KiB took {} reads",
            served() - before
        );
        check!(back == segs.concat(), "read back other bytes");
        let pages = provider::cache_pages(with_fake(|fake| fake.disk)).ok_or("no pages")?;
        check!(pages == 0, "a large vectored read filled {pages} pages");

        let sizes = [8usize; 17];
        let segs = segments(512, &sizes, 2);
        let before = served();
        write_vectored(disk, 512, &segs).map_err(|e| format!("write 17: {e:?}"))?;
        check!(
            served() == before + 2,
            "17 x 4 KiB took {} writes",
            served() - before
        );
        let last = with_fake(|fake| fake.last).ok_or("no request")?;
        check!(last.bytes == 4096 && last.lba == 512 + 128, "tail {last:?}");
        let back = read_vectored(disk, 512, &sizes)?;
        check!(back == segs.concat(), "17 segments read back other bytes");

        // A small run (8 x 4 KiB, within the read cache's size) on a cold
        // cache is one request, not one per page-aligned buffer; read again,
        // it is served from the cache.
        let sizes = [8usize; 8];
        let segs = segments(2048, &sizes, 3);
        write_vectored(disk, 2048, &segs).map_err(|e| format!("write 8: {e:?}"))?;
        let before = served();
        check!(
            read_vectored(disk, 2048, &sizes)? == segs.concat(),
            "a small run read back other bytes"
        );
        check!(
            served() == before + 1,
            "8 x 4 KiB on a cold cache took {} reads",
            served() - before
        );
        check!(
            read_vectored(disk, 2048, &sizes)? == segs.concat() && served() == before + 1,
            "a cached small run went to the stick"
        );
        Ok(())
    })();
    teardown();
    result
}

/// Odd segment sizes, one straddling the 64 KiB request boundary and one
/// larger than a whole request, a short final request; then the refusals:
/// a partial sector, past the end, and an empty run, none reaching the
/// provider.
pub fn segments_cross_request_boundaries() -> Result<(), String> {
    let disk = setup(Mode::Normal)?;
    let result = (|| {
        let sizes = [3usize, 120, 5, 1, 200, 7];
        let total: usize = sizes.iter().sum();
        let segs = segments(1000, &sizes, 3);
        let before = served();
        write_vectored(disk, 1000, &segs).map_err(|e| format!("write: {e:?}"))?;
        let requests = (total * SECTOR_SIZE).div_ceil(64 * 1024) as u64;
        check!(
            served() == before + requests,
            "{} writes, wanted {requests}",
            served() - before
        );
        check!(
            device_bytes(1000, total * SECTOR_SIZE) == segs.concat(),
            "the device differs"
        );
        // Read back cut differently from how it was written.
        let reread = [1usize, 1, 150, 2, 182];
        check!(reread.iter().sum::<usize>() == total, "test sizes");
        check!(
            read_vectored(disk, 1000, &reread)? == segs.concat(),
            "read back differs"
        );
        // A small run reads through the cache, one buffer at a time.
        check!(
            read_vectored(disk, 1000, &[1, 2, 1])? == segs.concat()[..4 * SECTOR_SIZE],
            "a small vectored read differs"
        );

        let before = served();
        let bad = [vec![0u8; SECTOR_SIZE], vec![0u8; 100]];
        expect_err(
            write_vectored(disk, 0, &bad),
            BlockError::Unsupported,
            "partial",
        )?;
        let over = segments(SECTORS - 4, &[2, 4], 4);
        expect_err(
            write_vectored(disk, SECTORS - 4, &over),
            BlockError::Bounds,
            "past the end",
        )?;
        check!(
            disk.write_sectors_vectored(0, &[]).is_ok(),
            "an empty write failed"
        );
        check!(
            disk.read_sectors_vectored(0, &mut []).is_ok(),
            "an empty read failed"
        );
        check!(served() == before, "a refused run reached the provider");
        Ok(())
    })();
    teardown();
    result
}

/// The second request of a three-request run fails: the run stops there,
/// the first request's bytes are on the device and the third's are not, and
/// the read cache serves what the device holds. A read failing part way
/// fails the call.
pub fn error_mid_request() -> Result<(), String> {
    let disk = setup(Mode::Normal)?;
    let result = (|| {
        let old = segments(0, &[384], 5);
        write_vectored(disk, 0, &old).map_err(|e| format!("seed: {e:?}"))?;
        disk.read_sectors(130, &mut [0u8; SECTOR_SIZE])
            .map_err(|e| format!("cache fill: {e:?}"))?; // a cached page
        let new = segments(0, &[100, 100, 184], 6);
        mode(Mode::FlakyEvery(served() + 2));
        let before = served();
        expect_err(
            write_vectored(disk, 0, &new),
            BlockError::Io,
            "a failed run",
        )?;
        check!(
            served() == before + 2,
            "{} requests after a failure",
            served() - before
        );
        let new_bytes = new.concat();
        let old_bytes = old.concat();
        let edge = 64 * 1024;
        check!(
            device_bytes(0, edge) == new_bytes[..edge],
            "the first request was lost"
        );
        check!(
            device_bytes(256, edge) == old_bytes[2 * edge..],
            "the request after the failure was sent"
        );
        mode(Mode::Normal);
        let mut sector = [0u8; SECTOR_SIZE];
        disk.read_sectors(130, &mut sector)
            .map_err(|e| format!("reread: {e:?}"))?;
        check!(
            sector[..] == device_bytes(130, SECTOR_SIZE)[..],
            "the cache kept stale bytes"
        );

        mode(Mode::FlakyEvery(served() + 2));
        let mut segs = [vec![0u8; 96 * 1024], vec![0u8; 96 * 1024]];
        let mut bufs: Vec<&mut [u8]> = segs.iter_mut().map(|seg| seg.as_mut_slice()).collect();
        expect_err(
            disk.read_sectors_vectored(0, &mut bufs),
            BlockError::Io,
            "a read failing part way",
        )?;
        mode(Mode::Normal);
        Ok(())
    })();
    teardown();
    result
}

/// Soak: random vectored writes and reads (1..12 segments of 1..24 sectors)
/// beside plain single-sector reads through the cache. Every read equals
/// what the device holds, so the cache never goes stale behind a vectored
/// write.
pub fn soak_vectored_io() -> Result<(), String> {
    let disk = setup(Mode::Normal)?;
    let result = (|| {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..1500u32 {
            let count = 1 + (next() % 12) as usize;
            let sizes: Vec<usize> = (0..count).map(|_| 1 + (next() % 24) as usize).collect();
            let total: usize = sizes.iter().sum();
            let lba = next() % (SECTORS - total as u64);
            match next() % 4 {
                0 => write_vectored(disk, lba, &segments(lba, &sizes, round as u8))
                    .map_err(|e| format!("round {round}: write: {e:?}"))?,
                1 => {
                    let mut sector = [0u8; SECTOR_SIZE];
                    disk.read_sectors(lba, &mut sector)
                        .map_err(|e| format!("round {round}: read: {e:?}"))?;
                    check!(
                        sector[..] == device_bytes(lba, SECTOR_SIZE)[..],
                        "round {round}: a cached sector at {lba} differs"
                    );
                }
                _ => check!(
                    read_vectored(disk, lba, &sizes)? == device_bytes(lba, total * SECTOR_SIZE),
                    "round {round}: vectored read {lba} {sizes:?} differs"
                ),
            }
        }
        let (stats, alive) = provider::stats(with_fake(|fake| fake.disk)).ok_or("no stats")?;
        check!(alive && stats.errors == 0, "stats {stats:?} alive {alive}");
        Ok(())
    })();
    teardown();
    result
}
