//! Vectored I/O on a provider disk: the ext2 block cache reads ahead and
//! writes back runs of contiguous blocks as lists of 4 KiB buffers
//! (`fs/ext2/volio.rs`). Each buffer as its own request cost a round trip
//! to `usbd` per block; here the run is gathered into the bounce buffer and
//! sent as requests of up to [`MAX_REQUEST_BYTES`], and a read's bytes are
//! scattered straight from the bounce buffer back into the caller's buffers.

use super::readcache::BYPASS_BYTES;
use super::{Op, UserDisk, MAX_REQUEST_BYTES};
use crate::block::{BlockDevice, BlockError, SECTOR_SIZE};

/// Bytes in `lens`, each a whole number of sectors (the trait's contract,
/// which the default checked one buffer at a time).
fn total_bytes(lens: impl Iterator<Item = usize>) -> Result<usize, BlockError> {
    let mut total = 0usize;
    for len in lens {
        if !len.is_multiple_of(SECTOR_SIZE) {
            return Err(BlockError::Unsupported);
        }
        total = total.checked_add(len).ok_or(BlockError::Bounds)?;
    }
    Ok(total)
}

/// Copy bytes `from..from + out.len()` of the concatenation of `segments`
/// into `out`.
fn gather(segments: &[&[u8]], from: usize, out: &mut [u8]) {
    let mut skip = from;
    let mut done = 0;
    for segment in segments {
        if done == out.len() {
            break;
        }
        if skip >= segment.len() {
            skip -= segment.len();
            continue;
        }
        let take = (segment.len() - skip).min(out.len() - done);
        out[done..done + take].copy_from_slice(&segment[skip..skip + take]);
        done += take;
        skip = 0;
    }
}

/// Copy `data` into the concatenation of `segments`, starting `from` bytes
/// in.
fn scatter(segments: &mut [&mut [u8]], from: usize, data: &[u8]) {
    let mut skip = from;
    let mut done = 0;
    for segment in segments.iter_mut() {
        if done == data.len() {
            break;
        }
        if skip >= segment.len() {
            skip -= segment.len();
            continue;
        }
        let take = (segment.len() - skip).min(data.len() - done);
        segment[skip..skip + take].copy_from_slice(&data[done..done + take]);
        done += take;
        skip = 0;
    }
}

/// The requests a transfer of `total` bytes from `lba` is cut into: (byte
/// offset, sector, length), each at most [`MAX_REQUEST_BYTES`].
fn pieces(lba: u64, total: usize) -> impl Iterator<Item = (usize, u64, usize)> {
    (0..total).step_by(MAX_REQUEST_BYTES).map(move |offset| {
        let at = lba + (offset / SECTOR_SIZE) as u64;
        (offset, at, (total - offset).min(MAX_REQUEST_BYTES))
    })
}

impl UserDisk {
    /// [`BlockDevice::read_sectors_vectored`]: a run larger than the read
    /// cache keeps ([`BYPASS_BYTES`], a stream) goes past it in requests of
    /// up to the bounce buffer; a small one is one read through the cache
    /// (one request on a miss), scattered from a staging copy.
    pub(super) fn read_vectored(&self, lba: u64, bufs: &mut [&mut [u8]]) -> Result<(), BlockError> {
        let total = total_bytes(bufs.iter().map(|buf| buf.len()))?;
        self.check_range(lba, total)?;
        if total <= BYPASS_BYTES {
            return self.read_small(lba, bufs, total);
        }
        let generation = self.generation();
        for (offset, at, len) in pieces(lba, total) {
            let mut drain = |bounce: &[u8]| scatter(bufs, offset, bounce);
            self.transact_with(generation, Op::Read, at, len, &|_| {}, &mut drain)?;
        }
        Ok(())
    }

    /// A run the read cache serves (at most [`BYPASS_BYTES`]): one buffer
    /// goes straight through; several are read as one into a staging copy
    /// (each through the cache would be a request per page-aligned buffer
    /// on a miss), or one at a time when the heap has no room for it.
    fn read_small(&self, lba: u64, bufs: &mut [&mut [u8]], total: usize) -> Result<(), BlockError> {
        if let [buf] = bufs {
            return self.read_sectors(lba, buf);
        }
        let mut staging = alloc::vec::Vec::new();
        if staging.try_reserve_exact(total).is_ok() {
            staging.resize(total, 0);
            self.read_sectors(lba, &mut staging)?;
            scatter(bufs, 0, &staging);
            return Ok(());
        }
        let mut at = lba;
        for buf in bufs.iter_mut() {
            self.read_sectors(at, buf)?;
            at += (buf.len() / SECTOR_SIZE) as u64;
        }
        Ok(())
    }

    /// [`BlockDevice::write_sectors_vectored`]: the run gathered into
    /// requests of up to the bounce buffer, in order, the first failure
    /// ending it. The read cache takes the new bytes as one write (or
    /// forgets the whole range after a failure, as `write_sectors` does).
    pub(super) fn write_vectored(&self, lba: u64, bufs: &[&[u8]]) -> Result<(), BlockError> {
        let total = total_bytes(bufs.iter().map(|buf| buf.len()))?;
        self.check_range(lba, total)?;
        if !self.is_writable() {
            return Err(BlockError::ReadOnly);
        }
        if total == 0 {
            return Ok(());
        }
        let generation = self.generation();
        let ticket = self.cache.lock().begin_write();
        let mut result = Ok(());
        for (offset, at, len) in pieces(lba, total) {
            let fill = |bounce: &mut [u8]| gather(bufs, offset, bounce);
            result = self.transact_with(generation, Op::Write, at, len, &fill, &mut |_| {});
            if result.is_err() {
                break;
            }
        }
        // A reclaim in the middle emptied the cache for the new disk.
        if self.current(generation) {
            let mut cache = self.cache.lock();
            match result {
                Ok(()) => cache.wrote_segments(ticket, lba, bufs),
                Err(_) => cache.forget(lba, (total / SECTOR_SIZE) as u64),
            }
        }
        result
    }
}
