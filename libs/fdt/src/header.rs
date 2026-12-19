//! The header (specification section 5.2) and the blocks it places.
//!
//! Ten big-endian words: the magic, the blob's total size, the offsets of
//! the structure block, the strings block and the memory reservation map,
//! the version and the oldest version it is compatible with, the boot CPU,
//! and the sizes of the strings and structure blocks. Every block must lie
//! after the header and inside `totalsize`, itself inside the bytes given.

use crate::{be32, Error};

/// The header's magic word.
pub const MAGIC: u32 = 0xd00d_feed;
/// The header's size in bytes (version 17).
pub const SIZE: usize = 40;
/// The version this reader writes and reads; it also reads any blob whose
/// `last_comp_version` is 16 or 17 (the block layout is the same).
pub const VERSION: u32 = 17;

/// The header's fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub total_size: u32,
    pub struct_offset: u32,
    pub strings_offset: u32,
    pub reservations_offset: u32,
    pub version: u32,
    pub last_compatible_version: u32,
    pub boot_cpu: u32,
    pub strings_size: u32,
    pub struct_size: u32,
}

/// The three blocks a valid header places, as slices of the blob.
pub(crate) struct Blocks<'a> {
    pub structs: &'a [u8],
    pub strings: &'a [u8],
    /// From the map's start to the end of the blob: the map has no size of
    /// its own, only a terminating entry.
    pub reservations: &'a [u8],
}

impl Header {
    /// Read and check the header at the start of `bytes`.
    pub fn read(bytes: &[u8]) -> Result<Header, Error> {
        let word = |index: usize| be32(bytes, index * 4).ok_or(Error::Truncated);
        if word(0)? != MAGIC {
            return Err(Error::BadMagic);
        }
        let header = Header {
            total_size: word(1)?,
            struct_offset: word(2)?,
            strings_offset: word(3)?,
            reservations_offset: word(4)?,
            version: word(5)?,
            last_compatible_version: word(6)?,
            boot_cpu: word(7)?,
            strings_size: word(8)?,
            struct_size: word(9)?,
        };
        if header.version < 16 || !(16..=VERSION).contains(&header.last_compatible_version) {
            return Err(Error::Version);
        }
        let total = header.total_size as usize;
        if total < SIZE || total > bytes.len() {
            return Err(Error::Truncated);
        }
        Ok(header)
    }

    /// The blocks inside the first `total_size` bytes of `bytes`.
    pub(crate) fn blocks<'a>(&self, bytes: &'a [u8]) -> Result<Blocks<'a>, Error> {
        let blob = bytes
            .get(..self.total_size as usize)
            .ok_or(Error::Truncated)?;
        let block = |offset: u32, size: u32, align: usize| {
            let start = offset as usize;
            let end = start.checked_add(size as usize).ok_or(Error::BadLayout)?;
            if start < SIZE || !start.is_multiple_of(align) || end > blob.len() {
                return Err(Error::BadLayout);
            }
            Ok(&blob[start..end])
        };
        let structs = block(self.struct_offset, self.struct_size, 4)?;
        let strings = block(self.strings_offset, self.strings_size, 1)?;
        let reservations_start = self.reservations_offset as usize;
        if reservations_start < SIZE
            || !reservations_start.is_multiple_of(8)
            || reservations_start > blob.len()
        {
            return Err(Error::BadLayout);
        }
        let reservations = &blob[reservations_start..];
        if !terminated(reservations) {
            return Err(Error::BadReservations);
        }
        Ok(Blocks {
            structs,
            strings,
            reservations,
        })
    }
}

/// Whether the reservation map ends with an all-zero entry inside `map`.
fn terminated(map: &[u8]) -> bool {
    map.as_chunks::<16>()
        .0
        .iter()
        .any(|entry| entry.iter().all(|&byte| byte == 0))
}
