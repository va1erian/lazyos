//! What the wait routing adds to a module ([`super`]): the four kernel
//! imports and their types, the three helpers' types and declarations,
//! and the helpers' bodies.

use super::{slot, ADDED, ADDED_TYPES, GROW, I32, I64, IMPORTS, MODULE};
use crate::code::{put_u32, Atomic};
use crate::reader::Reader;
use alloc::vec::Vec;

/// The type section with the four imports' types, then the three
/// helpers', appended at `types` on.
pub(super) fn type_section(
    section: &mut Reader<'_>,
    types: u32,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    section.u32()?;
    put_u32(types.checked_add(ADDED_TYPES).ok_or("too many types")?, out);
    out.extend_from_slice(section.rest());
    // The imports take the address as an `i64` (the offset added); in
    // [`ADDED`]'s order.
    out.extend([0x60, 3, I64, I32, I64, 1, I32]);
    out.extend([0x60, 3, I64, I64, I64, 1, I32]);
    out.extend([0x60, 2, I64, I32, 1, I32]);
    // `memory.grow`'s own type.
    out.extend([0x60, 1, I32, 1, I32]);
    // The helpers take the instruction's operands, then its offset.
    out.extend([0x60, 4, I32, I32, I64, I32, 1, I32]);
    out.extend([0x60, 4, I32, I64, I64, I32, 1, I32]);
    out.extend([0x60, 3, I32, I32, I32, 1, I32]);
    Ok(())
}

/// The import section with the kernel's three wait functions and its
/// grow appended.
pub(super) fn import_section(
    section: &mut Reader<'_>,
    types: u32,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let count = section.u32()?;
    put_u32(count.checked_add(IMPORTS).ok_or("too many imports")?, out);
    out.extend_from_slice(section.rest());
    let names = ADDED.iter().map(|(name, _)| *name).chain([GROW]);
    for (at, name) in names.enumerate() {
        for text in [MODULE, name] {
            put_u32(text.len() as u32, out);
            out.extend_from_slice(text.as_bytes());
        }
        out.push(0);
        put_u32(types + at as u32, out);
    }
    Ok(())
}

/// The function section with the three helpers, each of its type.
pub(super) fn function_section(
    section: &mut Reader<'_>,
    types: u32,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let count = section.u32()?;
    put_u32(
        count
            .checked_add(ADDED.len() as u32)
            .ok_or("too many functions")?,
        out,
    );
    out.extend_from_slice(section.rest());
    for (_, kind) in ADDED {
        put_u32(types + IMPORTS + slot(kind), out);
    }
    Ok(())
}

/// A helper's body: add the offset (its last parameter) to the address,
/// both as unsigned 64-bit numbers, call the kernel's `import`, and trap
/// on a negative answer, as the instruction traps.
pub(super) fn helper(kind: Atomic, import: u32) -> Vec<u8> {
    // Parameters: the address, the expected value or count, the timeout
    // (not for a notify), the offset; then one `i32` local, the answer.
    let offset: u8 = if kind == Atomic::Notify { 2 } else { 3 };
    let answer = offset + 1;
    let mut body = Vec::from([1, 1, I32]);
    // local.get 0; i64.extend_i32_u; local.get offset; i64.extend_i32_u;
    // i64.add
    body.extend([0x20, 0, 0xad, 0x20, offset, 0xad, 0x7c]);
    for param in 1..offset {
        body.extend([0x20, param]);
    }
    body.push(0x10);
    put_u32(import, &mut body);
    // local.tee; i32.const 0; i32.lt_s; if; unreachable; end; local.get; end
    body.extend([0x22, answer, 0x41, 0, 0x48, 0x04, 0x40, 0x00, 0x0b]);
    body.extend([0x20, answer, 0x0b]);
    body
}
