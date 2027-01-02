//! The bytes of an extended-attribute block, as Linux's ext2 and ext4 lay them
//! out: a header, then one entry a name, sorted, ending in four zero bytes;
//! the values fill the block from its end. Everything read here may come from
//! a hostile image, so [`parse`] checks every offset before it uses it.

use alloc::vec;
use alloc::vec::Vec;

use crate::layout::{le16, le32, put16, put32};
use crate::Ext2Error;

/// `h_magic`: what a set of attributes starts with, here and inside an inode.
pub(super) const MAGIC: u32 = 0xEA02_0000;

/// The header: the magic, `h_refcount`, `h_blocks` and `h_hash`, then
/// reserved words.
const H_MAGIC: usize = 0;
const H_REFCOUNT: usize = 4;
const H_BLOCKS: usize = 8;
const H_HASH: usize = 12;
const HEADER: usize = 32;

/// An entry: the name's length and namespace, where its value is, and a hash
/// of both; the name follows, padded to a word.
const E_NAME_LEN: usize = 0;
const E_NAME_INDEX: usize = 1;
const E_VALUE_OFFS: usize = 2;
const E_VALUE_BLOCK: usize = 4;
const E_VALUE_SIZE: usize = 8;
const E_HASH: usize = 12;
const ENTRY: usize = 16;

/// One attribute: the number of its namespace, its name within that, and its
/// value.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Item {
    pub(super) index: u8,
    pub(super) name: Vec<u8>,
    pub(super) value: Vec<u8>,
}

impl Item {
    /// The order of entries in a block, which a reader may stop searching at.
    fn key(&self) -> (u8, usize, &[u8]) {
        (self.index, self.name.len(), &self.name)
    }
}

/// Round up to a whole word.
const fn padded(len: usize) -> usize {
    len.next_multiple_of(4)
}

/// How many inodes share the block; `None` when it is no attribute block.
pub(super) fn sharers(raw: &[u8]) -> Option<u32> {
    let sound = le32(raw, H_MAGIC) == MAGIC && le32(raw, H_BLOCKS) == 1;
    sound.then(|| le32(raw, H_REFCOUNT)).filter(|&n| n != 0)
}

/// Write `count` as the number of inodes that share the block.
pub(super) fn set_sharers(raw: &mut [u8], count: u32) {
    put32(raw, H_REFCOUNT, count);
}

/// Every attribute in the block. One that contradicts itself (an entry or a
/// value out of bounds, values that add up to more than a block holds, one
/// kept in a block of its own) is [`Ext2Error::Invalid`].
pub(super) fn parse(raw: &[u8]) -> Result<Vec<Item>, Ext2Error> {
    sharers(raw).ok_or(Ext2Error::Invalid)?;
    let mut items = Vec::new();
    let (mut at, mut total) = (HEADER, 0usize);
    loop {
        let end = raw.get(at..at + 4).ok_or(Ext2Error::Invalid)?;
        if le32(end, 0) == 0 {
            return Ok(items);
        }
        let entry = raw.get(at..at + ENTRY).ok_or(Ext2Error::Invalid)?;
        let name_len = usize::from(entry[E_NAME_LEN]);
        let name = raw
            .get(at + ENTRY..at + ENTRY + name_len)
            .ok_or(Ext2Error::Invalid)?;
        let (from, size) = (
            usize::from(le16(entry, E_VALUE_OFFS)),
            le32(entry, E_VALUE_SIZE) as usize,
        );
        // Linux leaves the offset of an empty value at zero.
        let value = match size {
            0 => &[][..],
            _ => from
                .checked_add(size)
                .and_then(|end| raw.get(from..end))
                .ok_or(Ext2Error::Invalid)?,
        };
        total = total.saturating_add(size);
        if le32(entry, E_VALUE_BLOCK) != 0 || total > raw.len() {
            return Err(Ext2Error::Invalid);
        }
        items.push(Item {
            index: entry[E_NAME_INDEX],
            name: name.to_vec(),
            value: value.to_vec(),
        });
        at += ENTRY + padded(name_len);
    }
}

/// The block that holds `items`, for one inode; [`Ext2Error::NoSpace`] when
/// they do not fit in `size` bytes.
pub(super) fn build(mut items: Vec<Item>, size: usize) -> Result<Vec<u8>, Ext2Error> {
    let used: usize = items
        .iter()
        .map(|item| ENTRY + padded(item.name.len()) + padded(item.value.len()))
        .sum();
    if HEADER + used + 4 > size {
        return Err(Ext2Error::NoSpace);
    }
    items.sort_by(|a, b| a.key().cmp(&b.key()));
    let mut raw = vec![0u8; size];
    put32(&mut raw, H_MAGIC, MAGIC);
    put32(&mut raw, H_REFCOUNT, 1);
    put32(&mut raw, H_BLOCKS, 1);
    let (mut at, mut values, mut hash) = (HEADER, size, 0u32);
    let mut shareable = true;
    for item in &items {
        let (name_len, len) = (item.name.len(), item.value.len());
        if len != 0 {
            values -= padded(len);
            raw[values..values + len].copy_from_slice(&item.value);
            put16(&mut raw, at + E_VALUE_OFFS, values as u16);
        }
        let entry_hash = entry_hash(&item.name, &raw[values..values + padded(len)]);
        raw[at + E_NAME_LEN] = name_len as u8;
        raw[at + E_NAME_INDEX] = item.index;
        put32(&mut raw, at + E_VALUE_SIZE, len as u32);
        put32(&mut raw, at + E_HASH, entry_hash);
        raw[at + ENTRY..at + ENTRY + name_len].copy_from_slice(&item.name);
        hash = hash.rotate_left(16) ^ entry_hash;
        shareable &= entry_hash != 0;
        at += ENTRY + padded(name_len);
    }
    // A zero hash says "do not share this block": what an entry without one
    // asks for.
    put32(&mut raw, H_HASH, if shareable { hash } else { 0 });
    Ok(raw)
}

/// The hash of a name and its padded value, which `e2fsck` checks.
fn entry_hash(name: &[u8], value: &[u8]) -> u32 {
    let name = name
        .iter()
        .fold(0u32, |hash, &byte| hash.rotate_left(5) ^ u32::from(byte));
    value
        .as_chunks::<4>()
        .0
        .iter()
        .fold(name, |hash, word| hash.rotate_left(16) ^ le32(word, 0))
}
