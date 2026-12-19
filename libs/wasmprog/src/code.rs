//! One instruction at a time, for the wait routing of [`crate::waits`]:
//! each instruction of a body or a constant expression is read and written
//! out again, unchanged but for four kinds. A function index (`call`,
//! `return_call`, `ref.func`) moves past the imports the routing adds,
//! `memory.atomic.wait32`, `wait64` and `notify` become a call of the
//! routing's helper for that instruction and its offset, and
//! `memory.grow` a call of the kernel's grow.
//!
//! The decoder knows the immediates of every instruction a
//! `wasm32-wasip1-threads` program can hold: the core set with sign
//! extension, saturating truncation, bulk memory, reference types, tail
//! calls, multiple results, atomics and fixed and relaxed SIMD. Anything
//! else (exception handling, typed function references, GC, an unknown
//! prefix) is refused rather than guessed at: a guess that took the wrong
//! length could step over a wait, and a wait the routing missed holds the
//! one CPU in the program's own code.

use crate::reader::Reader;
use alloc::vec::Vec;

/// What a wait or notify instruction is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Atomic {
    /// `memory.atomic.notify`: `[i32 addr, i32 count] -> [i32]`.
    Notify,
    /// `memory.atomic.wait32`: `[i32 addr, i32 expected, i64 timeout] -> [i32]`.
    Wait32,
    /// `memory.atomic.wait64`: `[i32 addr, i64 expected, i64 timeout] -> [i32]`.
    Wait64,
}

impl Atomic {
    /// Its sub-opcode after the `0xfe` prefix, and the alignment (log2)
    /// the specification requires of it.
    fn of(sub: u32) -> Option<(Atomic, u32)> {
        match sub {
            0x00 => Some((Atomic::Notify, 2)),
            0x01 => Some((Atomic::Wait32, 2)),
            0x02 => Some((Atomic::Wait64, 3)),
            _ => None,
        }
    }
}

/// How indices move: function indices from `imported` on move up by
/// `added`, and a site becomes its offset and a call of `helper(kind)`.
pub trait Map {
    /// The new index of function `index`; an error for one the module
    /// does not have.
    fn func(&self, index: u32) -> Result<u32, &'static str>;
    /// Whether type `index` is one of the module's.
    fn ty(&self, index: u32) -> Result<(), &'static str>;
    /// The helper function a site of `kind` calls, or `None` while only
    /// counting.
    fn helper(&mut self, kind: Atomic) -> Option<u32>;
    /// The function a `memory.grow` calls, or `None` while only counting
    /// (which counts it).
    fn grow(&mut self) -> Result<Option<u32>, &'static str>;
    /// One more step of work (an instruction, a branch target, an
    /// index): the pace every few thousand.
    fn step(&mut self);
}

/// Where a read instruction leaves the block structure.
#[derive(PartialEq, Eq)]
pub enum Flow {
    /// `block`, `loop`, `if`: one level deeper.
    Open,
    /// `end`: one level out.
    End,
    /// Anything else.
    Other,
}

const MAX_LEB32: usize = 5;
const MAX_LEB64: usize = 10;
/// Value types a block, `select` or `ref.null` may name in one byte:
/// `i32`, `i64`, `f32`, `f64`, `v128`, `funcref`, `externref`.
const VALTYPES: [u8; 7] = [0x7f, 0x7e, 0x7d, 0x7c, 0x7b, 0x70, 0x6f];

/// Copy `len` bytes from the reader to `out`.
fn copy(code: &mut Reader<'_>, len: usize, out: &mut Vec<u8>) -> Result<(), &'static str> {
    out.extend_from_slice(code.take(len)?);
    Ok(())
}

/// Copy one LEB128 number of at most `max` bytes, unread.
fn copy_leb(code: &mut Reader<'_>, max: usize, out: &mut Vec<u8>) -> Result<(), &'static str> {
    for _ in 0..max {
        let byte = code.byte()?;
        out.push(byte);
        if byte & 0x80 == 0 {
            return Ok(());
        }
    }
    Err("a number longer than its type allows")
}

/// Write `value` as unsigned LEB128.
pub fn put_u32(mut value: u32, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// Copy a `u32` immediate.
fn copy_u32(code: &mut Reader<'_>, out: &mut Vec<u8>) -> Result<u32, &'static str> {
    let value = code.u32()?;
    put_u32(value, out);
    Ok(value)
}

/// A block type: empty, one value type, or a type index (a non-negative
/// 33-bit signed number, whose one-byte forms are the value types), which
/// must be one of the module's.
fn copy_block_type(
    code: &mut Reader<'_>,
    out: &mut Vec<u8>,
    map: &dyn Map,
) -> Result<(), &'static str> {
    let first = *code
        .rest()
        .first()
        .ok_or("the code ends inside a block type")?;
    if first == 0x40 || VALTYPES.contains(&first) {
        return copy(code, 1, out);
    }
    if (0x40..0x80).contains(&first) {
        return Err("a block of a type the routing does not know");
    }
    let from = out.len();
    copy_leb(code, MAX_LEB32, out)?;
    map.ty(s33_index(&out[from..])?)
}

/// The type index a block type's LEB128 bytes name (non-negative, so the
/// last byte's sign bit is clear).
fn s33_index(bytes: &[u8]) -> Result<u32, &'static str> {
    let mut value = 0u64;
    for (at, byte) in bytes.iter().enumerate() {
        value |= u64::from(byte & 0x7f) << (7 * at);
    }
    let last = bytes.last().copied().unwrap_or(0);
    if last & 0x40 != 0 {
        return Err("a block of a negative type index");
    }
    u32::try_from(value).map_err(|_| "a block type index past 32 bits")
}

/// Write `value` as signed LEB128 (an `i32.const` immediate).
fn put_i32(value: i32, out: &mut Vec<u8>) {
    let mut value = i64::from(value);
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        let done = (value == 0 && byte & 0x40 == 0) || (value == -1 && byte & 0x40 != 0);
        if done {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A memory argument: its alignment (with the memory-index flag) and
/// offset; returns both, the offset as a 32-bit memory's.
fn copy_memarg(code: &mut Reader<'_>, out: &mut Vec<u8>) -> Result<(u32, u32), &'static str> {
    let align = copy_u32(code, out)?;
    if align & 0x40 != 0 {
        // Multiple memories: a WASI program has one.
        if copy_u32(code, out)? != 0 {
            return Err("an access to a memory the program does not have");
        }
    }
    let offset = copy_u32(code, out)?;
    Ok((align & !0x40, offset))
}

/// Read one instruction from `code`, writing it (rewritten where `map`
/// says) to `out`. `sites` counts the waits and notifies seen.
pub fn instruction(
    code: &mut Reader<'_>,
    out: &mut Vec<u8>,
    map: &mut dyn Map,
    sites: &mut u32,
) -> Result<Flow, &'static str> {
    let op = code.byte()?;
    match op {
        0xfe => return atomic(code, out, map, sites),
        0x40 => return grow(code, out, map),
        0xfc => {
            out.push(op);
            bulk(code, out)?;
            return Ok(Flow::Other);
        }
        0xfd => {
            out.push(op);
            simd(code, out)?;
            return Ok(Flow::Other);
        }
        _ => out.push(op),
    }
    match op {
        0x02..=0x04 => {
            copy_block_type(code, out, map)?;
            return Ok(Flow::Open);
        }
        0x0b => return Ok(Flow::End),
        0x00 | 0x01 | 0x05 | 0x0f | 0x1a | 0x1b | 0x45..=0xc4 | 0xd1 => {}
        0x0c | 0x0d | 0x20..=0x26 => {
            copy_u32(code, out)?;
        }
        0x0e => {
            let targets = copy_u32(code, out)?;
            for _ in 0..=targets {
                copy_u32(code, out)?;
                map.step();
            }
        }
        0x10 | 0x12 | 0xd2 => {
            let index = code.u32()?;
            put_u32(map.func(index)?, out);
        }
        0x11 | 0x13 => {
            map.ty(copy_u32(code, out)?)?;
            copy_u32(code, out)?;
        }
        0x1c => {
            // A typed `select` names exactly one type.
            if copy_u32(code, out)? != 1 {
                return Err("a select of other than one type");
            }
            let ty = code.byte()?;
            if !VALTYPES.contains(&ty) {
                return Err("a select of a type the routing does not know");
            }
            out.push(ty);
        }
        0x28..=0x3e => {
            copy_memarg(code, out)?;
        }
        0x3f => {
            if copy_u32(code, out)? != 0 {
                return Err("an access to a memory the program does not have");
            }
        }
        0x41 => copy_leb(code, MAX_LEB32, out)?,
        0x42 => copy_leb(code, MAX_LEB64, out)?,
        0x43 => copy(code, 4, out)?,
        0x44 => copy(code, 8, out)?,
        0xd0 => {
            // `funcref` or `externref`.
            let heap = code.byte()?;
            if !VALTYPES[5..].contains(&heap) {
                return Err("a null reference of a type the routing does not know");
            }
            out.push(heap);
        }
        _ => return Err("an instruction the wait routing does not know"),
    }
    Ok(Flow::Other)
}

/// `memory.grow`: a call of the kernel's grow, whose type is the
/// instruction's (`[i32 pages] -> [i32]`); copied as it is while counting.
fn grow(code: &mut Reader<'_>, out: &mut Vec<u8>, map: &mut dyn Map) -> Result<Flow, &'static str> {
    if code.u32()? != 0 {
        return Err("an access to a memory the program does not have");
    }
    match map.grow()? {
        Some(function) => {
            out.push(0x10);
            put_u32(function, out);
        }
        None => out.extend([0x40, 0x00]),
    }
    Ok(Flow::Other)
}

/// After `0xfe`: a wait or notify becomes a call of its helper; every
/// other atomic instruction is copied.
fn atomic(
    code: &mut Reader<'_>,
    out: &mut Vec<u8>,
    map: &mut dyn Map,
    sites: &mut u32,
) -> Result<Flow, &'static str> {
    let sub = code.u32()?;
    if let Some((kind, natural)) = Atomic::of(sub) {
        let mut scratch = Vec::new();
        let (align, offset) = copy_memarg(code, &mut scratch)?;
        if align != natural {
            return Err("a wait or notify that is not naturally aligned");
        }
        *sites = sites.checked_add(1).ok_or("too many waits")?;
        match map.helper(kind) {
            Some(helper) => {
                // The offset, as the helper's last argument (its bits:
                // the helper takes it as unsigned).
                out.push(0x41);
                put_i32(offset as i32, out);
                out.push(0x10);
                put_u32(helper, out);
            }
            None => {
                out.push(0xfe);
                put_u32(sub, out);
                out.extend_from_slice(&scratch);
            }
        }
        return Ok(Flow::Other);
    }
    out.push(0xfe);
    put_u32(sub, out);
    match sub {
        // `atomic.fence`: one reserved zero byte.
        0x03 => {
            if code.byte()? != 0 {
                return Err("an atomic fence with a nonzero flag");
            }
            out.push(0);
        }
        0x10..=0x4e => {
            copy_memarg(code, out)?;
        }
        _ => return Err("an atomic instruction the wait routing does not know"),
    }
    Ok(Flow::Other)
}

/// After `0xfc`: saturating truncation, bulk memory and table instructions.
/// A memory index must be 0, as in [`copy_memarg`]: a WASI program has one
/// memory.
fn bulk(code: &mut Reader<'_>, out: &mut Vec<u8>) -> Result<(), &'static str> {
    let sub = copy_u32(code, out)?;
    // The immediates: indices of other things, then of memories.
    let (others, memories) = match sub {
        0..=7 => (0, 0),
        // `memory.init`: a data segment and a memory.
        8 => (1, 1),
        // `data.drop`, `elem.drop`, `table.grow`, `table.size`, `table.fill`.
        9 | 13 | 15..=17 => (1, 0),
        // `memory.copy`: two memories; `memory.fill`: one.
        10 => (0, 2),
        11 => (0, 1),
        // `table.init`, `table.copy`.
        12 | 14 => (2, 0),
        _ => return Err("a bulk instruction the wait routing does not know"),
    };
    for _ in 0..others {
        copy_u32(code, out)?;
    }
    for _ in 0..memories {
        if copy_u32(code, out)? != 0 {
            return Err("an access to a memory the program does not have");
        }
    }
    Ok(())
}

/// The fixed-width SIMD opcodes no instruction has (gaps the proposal
/// left): refused rather than guessed immediate-free.
const UNASSIGNED_SIMD: [u32; 20] = [
    0x9a, 0xa2, 0xa5, 0xa6, 0xaf, 0xb0, 0xb2, 0xb3, 0xb4, 0xbb, 0xc2, 0xc5, 0xc6, 0xcf, 0xd0, 0xd2,
    0xd3, 0xd4, 0xe2, 0xee,
];

/// After `0xfd`: fixed-width SIMD (0 to 255) and relaxed SIMD (256 to
/// 275), by the immediates each takes.
fn simd(code: &mut Reader<'_>, out: &mut Vec<u8>) -> Result<(), &'static str> {
    let sub = copy_u32(code, out)?;
    match sub {
        // Loads and stores, `load32_zero` and `load64_zero`.
        0..=11 | 92 | 93 => {
            copy_memarg(code, out)?;
        }
        // `v128.const`, `i8x16.shuffle`: sixteen bytes.
        12 | 13 => copy(code, 16, out)?,
        // Lane extracts and replaces: a lane byte.
        21..=34 => copy(code, 1, out)?,
        // Lane loads and stores: a memory argument and a lane byte.
        84..=91 => {
            copy_memarg(code, out)?;
            copy(code, 1, out)?;
        }
        // Every other assigned one takes no immediate.
        0..=275 if !UNASSIGNED_SIMD.contains(&sub) => {}
        _ => return Err("a SIMD instruction the wait routing does not know"),
    }
    Ok(())
}
