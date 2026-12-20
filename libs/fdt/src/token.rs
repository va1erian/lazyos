//! The structure block's tokens (specification section 5.4), read one at a
//! time with every offset and length checked.
//!
//! Each token is a big-endian word on a 4-byte boundary:
//!
//! * `BEGIN_NODE` (1), then the node's name, NUL-terminated, padded to 4;
//! * `END_NODE` (2);
//! * `PROP` (3), then the value's length and its name's offset in the
//!   strings block, then the value, padded to 4;
//! * `NOP` (4), which readers skip;
//! * `END` (9), the last token.

use crate::{be32, Error};

const BEGIN_NODE: u32 = 1;
const END_NODE: u32 = 2;
const PROP: u32 = 3;
const NOP: u32 = 4;
const END: u32 = 9;

/// One token, its strings and value borrowed from the blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token<'a> {
    BeginNode(&'a str),
    EndNode,
    Prop { name: &'a str, value: &'a [u8] },
    Nop,
    End,
}

/// A read position in the structure block.
#[derive(Clone, Debug)]
pub struct Cursor<'a> {
    structs: &'a [u8],
    strings: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(structs: &'a [u8], strings: &'a [u8], offset: usize) -> Cursor<'a> {
        Cursor {
            structs,
            strings,
            offset,
        }
    }

    /// Where the next token starts.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Read the token at the cursor and move past it. Every success moves
    /// the cursor forward by at least four bytes, so a loop over `next`
    /// ends within the block's size.
    #[allow(clippy::should_implement_trait)] // A fallible read, not an iterator.
    pub fn next(&mut self) -> Result<Token<'a>, Error> {
        let at = self.offset;
        let kind = be32(self.structs, at).ok_or(Error::BadToken(at))?;
        let body = at + 4;
        let (token, end) = match kind {
            BEGIN_NODE => {
                let name = cstr(self.structs, body).ok_or(Error::BadName(at))?;
                (Token::BeginNode(name), body + name.len() + 1)
            }
            END_NODE => (Token::EndNode, body),
            NOP => (Token::Nop, body),
            END => (Token::End, body),
            PROP => {
                let len = be32(self.structs, body).ok_or(Error::BadToken(at))? as usize;
                let name_offset = be32(self.structs, body + 4).ok_or(Error::BadToken(at))?;
                let name = cstr(self.strings, name_offset as usize).ok_or(Error::BadName(at))?;
                let value_start = body + 8;
                let value_end = value_start.checked_add(len).ok_or(Error::BadToken(at))?;
                let value = self
                    .structs
                    .get(value_start..value_end)
                    .ok_or(Error::BadToken(at))?;
                (Token::Prop { name, value }, value_end)
            }
            _ => return Err(Error::BadToken(at)),
        };
        // `end` is at most the block's length plus 3, far from overflow.
        self.offset = end.next_multiple_of(4);
        Ok(token)
    }
}

/// The NUL-terminated UTF-8 string at `at` in `bytes`, without its NUL.
pub(crate) fn cstr(bytes: &[u8], at: usize) -> Option<&str> {
    let tail = bytes.get(at..)?;
    let len = tail.iter().position(|&byte| byte == 0)?;
    core::str::from_utf8(&tail[..len]).ok()
}
