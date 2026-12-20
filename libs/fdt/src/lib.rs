//! Flattened device trees (Devicetree Specification v0.4, chapter 5) for
//! the aarch64 kernel's boot (docs/aarch64-port-plan.md, AA1).
//!
//! A device tree is how firmware (QEMU, U-Boot) tells the kernel what the
//! board holds: its memory, its console, its interrupt controller. It is
//! untrusted input. [`Fdt::new`] checks the header and walks the whole
//! structure block once: every token in bounds and aligned, every name and
//! string terminated inside its block, nodes balanced and at most
//! [`MAX_DEPTH`] levels, a node's properties before its children, one root,
//! and no more than [`header::MAX_SIZE`] bytes.
//! What it accepts the queries then read without a further error; they
//! still index with checked reads, so a broken promise ends an iteration
//! early and never panics.
//!
//! * [`header`]: the 40-byte header and where its blocks lie.
//! * [`token`]: the structure block's tokens, read one at a time.
//! * [`node`]: a node, its properties, its children and its `reg`.
//! * [`query`]: paths, `compatible`, aliases, `chosen/stdout-path`, memory
//!   and reservations.
//! * `build` (tests and the `fuzz` feature): a writer of test trees.
//!
//! `no_std` and no `alloc`: the kernel reads the tree before it has a heap.

#![no_std]

#[cfg(any(test, feature = "fuzz"))]
extern crate std;

#[cfg(any(test, feature = "fuzz"))]
pub mod build;
#[cfg(any(test, feature = "fuzz"))]
pub mod fuzz;
pub mod header;
pub mod node;
pub mod query;
pub mod token;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_hostile;

pub use header::Header;
pub use node::{Cells, Node, Prop, Reg, StrList};
pub use query::{MemoryRegion, Stdout};

use token::{Cursor, Token};

/// How many levels of nodes a tree may have: the root is depth 0, so every
/// node's [`Node::depth`] is below this. Real trees stay under ten levels;
/// the bound keeps [`query::Nodes`]'s stack fixed.
pub const MAX_DEPTH: usize = 32;

/// Why a blob is not a device tree LazyOS reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Shorter than its header, or than the size the header gives.
    Truncated,
    /// Not `0xd00dfeed`.
    BadMagic,
    /// Larger than [`header::MAX_SIZE`].
    TooLarge,
    /// A version this reader does not know: it reads version 17 and later
    /// blobs that stay compatible with 16 or 17.
    Version,
    /// A block outside the blob, or overlapping the header.
    BadLayout,
    /// The reservation map is not terminated inside its block.
    BadReservations,
    /// A token the specification does not define, or one out of place,
    /// at this offset in the structure block.
    BadToken(usize),
    /// A node or property name not terminated, not UTF-8, or out of the
    /// strings block, at this offset in the structure block.
    BadName(usize),
    /// More than [`MAX_DEPTH`] levels of nodes.
    TooDeep,
    /// A property after a child node of the same node, at this offset.
    PropertyAfterChild(usize),
    /// Not exactly one root node, or tokens after its end.
    BadRoot,
}

/// A validated device tree.
#[derive(Clone, Copy, Debug)]
pub struct Fdt<'a> {
    header: Header,
    structs: &'a [u8],
    strings: &'a [u8],
    reservations: &'a [u8],
}

impl<'a> Fdt<'a> {
    /// Check `bytes` and walk its structure once; see the module's rules.
    pub fn new(bytes: &'a [u8]) -> Result<Fdt<'a>, Error> {
        let header = Header::read(bytes)?;
        let blocks = header.blocks(bytes)?;
        let fdt = Fdt {
            header,
            structs: blocks.structs,
            strings: blocks.strings,
            reservations: blocks.reservations,
        };
        fdt.validate()?;
        Ok(fdt)
    }

    /// The header as read.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// The root node.
    pub fn root(&self) -> Node<'a> {
        // `validate` proved the first non-NOP token begins the root.
        let mut cursor = Cursor::new(self.structs, self.strings, 0);
        loop {
            match cursor.next() {
                Ok(Token::BeginNode(name)) => {
                    return Node::new(*self, cursor.offset(), name, 0, Cells::ROOT_PARENT)
                }
                Ok(Token::Nop) => continue,
                // Unreachable after `validate`: an empty root keeps every
                // query total.
                _ => return Node::new(*self, self.structs.len(), "", 0, Cells::ROOT_PARENT),
            }
        }
    }

    pub(crate) fn cursor(&self, offset: usize) -> Cursor<'a> {
        Cursor::new(self.structs, self.strings, offset)
    }

    pub(crate) fn reservations(&self) -> &'a [u8] {
        self.reservations
    }

    /// The structural walk [`Fdt::new`] promises.
    fn validate(&self) -> Result<(), Error> {
        let mut cursor = self.cursor(0);
        let mut depth = 0usize;
        let mut roots = 0usize;
        // Per open node: whether a child has begun (no property may follow).
        let mut child_seen = [false; MAX_DEPTH + 1];
        loop {
            let at = cursor.offset();
            match cursor.next()? {
                Token::Nop => {}
                Token::BeginNode(_) => {
                    if depth == 0 {
                        roots += 1;
                        if roots > 1 {
                            return Err(Error::BadRoot);
                        }
                    } else {
                        child_seen[depth] = true;
                    }
                    depth += 1;
                    if depth > MAX_DEPTH {
                        return Err(Error::TooDeep);
                    }
                    child_seen[depth] = false;
                }
                Token::Prop { .. } => {
                    if depth == 0 {
                        return Err(Error::BadToken(at));
                    }
                    if child_seen[depth] {
                        return Err(Error::PropertyAfterChild(at));
                    }
                }
                Token::EndNode => {
                    if depth == 0 {
                        return Err(Error::BadToken(at));
                    }
                    depth -= 1;
                }
                Token::End => {
                    return if depth == 0 && roots == 1 {
                        Ok(())
                    } else {
                        Err(Error::BadRoot)
                    };
                }
            }
        }
    }
}

/// A big-endian `u32` at `at`, if the four bytes are there.
pub(crate) fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    let word = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([word[0], word[1], word[2], word[3]]))
}

/// A big-endian `u64` at `at`, if the eight bytes are there.
pub(crate) fn be64(bytes: &[u8], at: usize) -> Option<u64> {
    let high = be32(bytes, at)?;
    let low = be32(bytes, at.checked_add(4)?)?;
    Some((u64::from(high) << 32) | u64::from(low))
}
