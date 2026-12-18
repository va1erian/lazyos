//! The sections outside the code that hold function indices, rewritten for
//! the wait routing ([`crate::waits`]): tables and globals (initialiser
//! expressions, which may hold `ref.func`), exports, the start function
//! and element segments. Every index is moved by the routing's map; the
//! rest is copied as it was read.

use crate::code::{put_u32, Map};
use crate::reader::Reader;
use crate::waits::{expr, Moves};
use alloc::vec::Vec;

/// The functions an import section imports (they come first in the
/// function index space).
pub(crate) fn function_imports(section: &[u8]) -> Result<u32, &'static str> {
    let mut imports = Reader::new(section);
    let mut functions = 0u32;
    for _ in 0..imports.u32()? {
        imports.name()?;
        imports.name()?;
        match imports.byte()? {
            0 => {
                imports.u32()?;
                functions += 1;
            }
            2 => {
                let flags = imports.byte()?;
                imports.u32()?;
                if flags & 1 != 0 {
                    imports.u32()?;
                }
            }
            _ => return Err("a WASI program imports only functions and its memory"),
        }
    }
    Ok(functions)
}

/// Rewrite section `id` (table 4, global 6, export 7, start 8, element 9).
pub(crate) fn indices(
    id: u8,
    section: &mut Reader<'_>,
    moves: &mut Moves,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    if id == 8 {
        let start = section.u32()?;
        put_u32(moves.func(start)?, out);
        return done(section);
    }
    let count = section.u32()?;
    put_u32(count, out);
    for _ in 0..count {
        moves.step();
        match id {
            4 => table(section, moves, out)?,
            6 => global(section, moves, out)?,
            7 => export(section, moves, out)?,
            _ => element(section, moves, out)?,
        }
    }
    done(section)
}

/// A section must hold exactly its entries.
fn done(section: &Reader<'_>) -> Result<(), &'static str> {
    if section.is_empty() {
        Ok(())
    } else {
        Err("a section longer than its contents")
    }
}

/// Copy one byte, which must be one of `allowed`.
fn byte_of(
    section: &mut Reader<'_>,
    allowed: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let byte = section.byte()?;
    if !allowed.contains(&byte) {
        return Err("a type or flag the wait routing does not know");
    }
    out.push(byte);
    Ok(())
}

/// `funcref` or `externref`.
const REFTYPES: [u8; 2] = [0x70, 0x6f];
/// Every value type a global may have.
const VALTYPES: [u8; 7] = [0x7f, 0x7e, 0x7d, 0x7c, 0x7b, 0x70, 0x6f];

/// A table: its type, and an initialiser when it has one (`0x40 0x00`).
fn table(
    section: &mut Reader<'_>,
    moves: &mut Moves,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let with_init = section.rest().first() == Some(&0x40);
    if with_init {
        byte_of(section, &[0x40], out)?;
        byte_of(section, &[0x00], out)?;
    }
    byte_of(section, &REFTYPES, out)?;
    // Limits: a minimum, or a minimum and a maximum (32-bit tables only).
    let flags = section.byte()?;
    if flags > 1 {
        return Err("a table the wait routing does not know");
    }
    out.push(flags);
    put_u32(section.u32()?, out);
    if flags == 1 {
        put_u32(section.u32()?, out);
    }
    if with_init {
        expr(section, out, moves)?;
    }
    Ok(())
}

/// A global: its type, mutability and initialiser.
fn global(
    section: &mut Reader<'_>,
    moves: &mut Moves,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    byte_of(section, &VALTYPES, out)?;
    byte_of(section, &[0, 1], out)?;
    expr(section, out, moves)
}

/// An export: a function's index moves.
fn export(
    section: &mut Reader<'_>,
    moves: &mut Moves,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let name = section.name()?;
    put_u32(name.len() as u32, out);
    out.extend_from_slice(name);
    let kind = section.byte()?;
    out.push(kind);
    let index = section.u32()?;
    put_u32(if kind == 0 { moves.func(index)? } else { index }, out);
    Ok(())
}

/// An element segment, by its flags: bit 0 passive or declarative, bit 1
/// an explicit table (active) or declarative (passive), bit 2 expressions
/// rather than function indices.
fn element(
    section: &mut Reader<'_>,
    moves: &mut Moves,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let flags = section.u32()?;
    if flags > 7 {
        return Err("an element segment the wait routing does not know");
    }
    put_u32(flags, out);
    let active = flags & 1 == 0;
    let explicit = flags & 2 != 0;
    let exprs = flags & 4 != 0;
    if active && explicit {
        put_u32(section.u32()?, out);
    }
    if active {
        expr(section, out, moves)?;
    }
    if !active || explicit {
        // An element kind (0x00, functions) or a reference type.
        if exprs {
            byte_of(section, &REFTYPES, out)?;
        } else {
            byte_of(section, &[0x00], out)?;
        }
    }
    let count = section.u32()?;
    put_u32(count, out);
    for _ in 0..count {
        moves.step();
        if exprs {
            expr(section, out, moves)?;
        } else {
            let index = section.u32()?;
            put_u32(moves.func(index)?, out);
        }
    }
    Ok(())
}
