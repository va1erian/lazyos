//! The checker's look at extended-attribute blocks: written apart from
//! `xattr/block.rs`, from the format's description, so that a mistake there
//! does not hide here.

use std::format;
use std::vec::Vec;

use super::{le16, le32, Checker};

impl<'a> Checker<'a> {
    /// Claim the attribute block of `inode`, if it has one, and check it.
    pub(super) fn claim_attributes(&mut self, ino: u32, inode: &'a [u8], owned: &mut u32) {
        let block = le32(inode, 0x68);
        if block == 0 {
            return;
        }
        if le32(self.d, 1024 + 0x5C) & 0x8 == 0 {
            self.problem(format!("inode {ino} has attributes, the volume none"));
        }
        let mut claimed = Vec::new();
        self.claim_tree(ino, block, 0, &mut claimed, owned);
        if claimed.is_empty() {
            return; // reported
        }
        if let Err(why) = attributes(self.block(block)) {
            self.problem(format!("attribute block {block} of inode {ino}: {why}"));
        }
    }
}

/// Whether `raw` is a sound attribute block of one inode.
fn attributes(raw: &[u8]) -> Result<(), &'static str> {
    if (le32(raw, 0), le32(raw, 4), le32(raw, 8)) != (0xEA02_0000, 1, 1) {
        return Err("bad header");
    }
    let (mut at, mut last, mut all) = (32, None, 0u32);
    let mut spans: Vec<(usize, usize)> = Vec::new();
    while le32(raw, at) != 0 {
        let (name_len, index) = (usize::from(raw[at]), raw[at + 1]);
        let (from, size) = (le16(raw, at + 2) as usize, le32(raw, at + 8) as usize);
        let end = at + 16 + name_len.next_multiple_of(4);
        if end + 4 > raw.len() {
            return Err("an entry runs off the block");
        }
        let name = &raw[at + 16..at + 16 + name_len];
        if last.is_some_and(|before| before >= (index, name_len, name)) {
            return Err("entries out of order");
        }
        last = Some((index, name_len, name));
        let room = size.next_multiple_of(4);
        if size != 0 && (from % 4 != 0 || from + room > raw.len()) {
            return Err("a value out of bounds");
        }
        let mut hash = 0u32;
        for &byte in name {
            hash = (hash << 5) ^ (hash >> 27) ^ u32::from(byte);
        }
        if size != 0 {
            spans.push((from, from + room));
            for word in (from..from + room).step_by(4) {
                hash = (hash << 16) ^ (hash >> 16) ^ le32(raw, word);
            }
        }
        if le32(raw, at + 12) != hash {
            return Err("a wrong entry hash");
        }
        all = (all << 16) ^ (all >> 16) ^ hash;
        at = end;
    }
    spans.push((32, at + 4));
    spans.sort_unstable();
    if spans.windows(2).any(|pair| pair[0].1 > pair[1].0) {
        return Err("values overlap");
    }
    // Zero stands for "not to be shared".
    match le32(raw, 12) {
        0 => Ok(()),
        hash if hash == all => Ok(()),
        _ => Err("a wrong block hash"),
    }
}
