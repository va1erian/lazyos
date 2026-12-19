//! Waits and growth the kernel sees (stage WA4b,
//! docs/arch-abstraction-plan.md 5.3): the loader's rewrite of a WASI
//! program's `memory.atomic.wait32`, `wait64`, `notify` and `memory.grow`.
//!
//! WebAssembly blocks a thread only in `memory.atomic.wait`, an
//! instruction of the program's own code, and the standard library and
//! wasi-libc use it inline (`Mutex`, `Condvar`, `join`, the allocator's
//! lock). On the wasm kernel one Worker holds the CPU at a time, so a
//! thread waiting there would hold it: nobody could run to wake it. The
//! loader therefore routes every such instruction to the kernel before the
//! host compiles the module: each becomes `i32.const <offset>` and a call
//! of one of three helpers the rewrite appends (one per instruction), which
//! adds the offset to the address in 64 bits and calls one of three kernel
//! imports it adds ([`WAIT32`], [`WAIT64`], [`NOTIFY`], from [`MODULE`]);
//! the kernel parks the thread on its futex queue and gives the CPU to
//! another. A helper traps (`unreachable`) when the kernel answers that the
//! address was out of bounds or unaligned, as the instruction would have.
//!
//! A program's own `memory.grow` would grow its memory unseen by any
//! call, so its uid could not be charged for it before it holds it. Each
//! becomes a call of a fourth kernel import, [`GROW`] (`(i32) -> i32`, the
//! instruction's own type, so no helper), which charges the growth and
//! grows the memory, answering as the instruction does (the old size in
//! pages, or -1). With every grow routed, a WASI program's memory is only
//! ever grown by the kernel.
//!
//! The added imports come after the module's own, so every function index
//! from the first defined function on moves up by four: in `call`,
//! `return_call` and `ref.func`, exports, the start function, element
//! segments, and global and table initialisers (`sections`). An index past
//! the module's functions is refused rather than moved onto a helper. The
//! `name` section, whose indices would then be wrong, is dropped; other
//! custom sections stay. Every site is routed or the module is refused
//! (`code`): one left behind would block the CPU.
//!
//! **Cost.** Three passes over the module (its shape, the sites, the
//! rewrite), a pace call every [`PACE_EVERY`] steps (a section, an
//! instruction, a branch target, a local group, an entry, an index). The
//! output has a bound once the sites are counted (`bound`), `admit` is
//! asked for it, and the output is written in one buffer of that size,
//! each length in place (`sized_end`): nothing else grows with the module
//! but the count's copy of one instruction.

use crate::code::{self, put_u32, Atomic, Flow};
use crate::reader::Reader;
use crate::sections;
use added::{function_section, helper, import_section, type_section};
use alloc::vec::Vec;

mod added;

/// Where the kernel's wait functions are imported from.
pub const MODULE: &str = "lazyos";
/// `(i64 address, i32 expected, i64 timeout_ns) -> i32`: 0 woken, 1 not
/// equal, 2 timed out, negative for a trap.
pub const WAIT32: &str = "atomic_wait32";
/// `(i64 address, i64 expected, i64 timeout_ns) -> i32`, as [`WAIT32`].
pub const WAIT64: &str = "atomic_wait64";
/// `(i64 address, i32 count) -> i32`: the waiters woken, negative for a
/// trap.
pub const NOTIFY: &str = "atomic_notify";
/// `(i32 pages) -> i32`: `memory.grow`'s answer, the old size in pages or
/// -1 when the growth was refused (the quota or the memory's maximum).
pub const GROW: &str = "memory_grow";

/// The waits' imports and helpers the rewrite adds, in order (their types
/// follow the module's own, then [`GROW`]'s, then the helpers' three, and
/// the helpers follow the module's functions in the same order too).
pub(crate) const ADDED: [(&str, Atomic); 3] = [
    (WAIT32, Atomic::Wait32),
    (WAIT64, Atomic::Wait64),
    (NOTIFY, Atomic::Notify),
];
/// The imports the rewrite adds: the waits', then [`GROW`]'s.
pub(crate) const IMPORTS: u32 = ADDED.len() as u32 + 1;
/// [`GROW`]'s place among the added imports.
const GROW_SLOT: u32 = ADDED.len() as u32;

const I32: u8 = 0x7f;
const I64: u8 = 0x7e;
/// Steps between two calls of the pace.
const PACE_EVERY: u32 = 8_192;
/// The most a site grows: an `i32.const` of the offset (6 bytes) and a
/// `call` (6) replace an instruction of at least 4 bytes.
const GROWTH_PER_SITE: usize = 8;
/// What the added types, imports, functions and helpers take, at most.
const GROWTH_FIXED: usize = 512;
/// The types the rewrite adds: one per added import, one per helper.
pub(crate) const ADDED_TYPES: u32 = IMPORTS + ADDED.len() as u32;

/// What [`route`] answers when `admit` refused its memory.
pub const NO_MEMORY: &str = "no memory to route the module's waits";

/// A module whose waits were routed to the kernel.
#[derive(Debug)]
pub struct Routed {
    /// The rewritten module.
    pub bytes: Vec<u8>,
    /// Wait and notify instructions routed.
    pub sites: u32,
    /// `memory.grow` instructions routed.
    pub grows: u32,
    /// Helpers added.
    pub helpers: u32,
}

/// The position of `kind` in [`ADDED`]: its import's, type's and helper's
/// place.
pub(crate) fn slot(kind: Atomic) -> u32 {
    match kind {
        Atomic::Wait32 => 0,
        Atomic::Wait64 => 1,
        Atomic::Notify => 2,
    }
}

/// How the rewrite moves indices.
pub(crate) struct Moves {
    /// Functions the module imports: indices below stay.
    imported: u32,
    /// Functions the module has, imported and defined: indices from here
    /// on are not the module's.
    functions: u32,
    /// Types the module defines: type indices from here on are not its.
    types: u32,
    /// The first helper's index, once counted.
    first_helper: u32,
    counting: bool,
    /// `memory.grow` instructions seen while counting.
    grows: u32,
    /// Steps taken, for the pace.
    steps: u32,
    pace: fn(),
}

impl code::Map for Moves {
    fn func(&self, index: u32) -> Result<u32, &'static str> {
        if index >= self.functions {
            return Err("a function index past the module's functions");
        }
        if self.counting || index < self.imported {
            Ok(index)
        } else {
            // Below `functions`, which `route` checked leaves room for
            // the added imports.
            Ok(index + IMPORTS)
        }
    }

    fn ty(&self, index: u32) -> Result<(), &'static str> {
        if index < self.types {
            Ok(())
        } else {
            Err("a type index past the module's types")
        }
    }

    fn helper(&mut self, kind: Atomic) -> Option<u32> {
        (!self.counting).then(|| self.first_helper + slot(kind))
    }

    fn grow(&mut self) -> Result<Option<u32>, &'static str> {
        if self.counting {
            self.grows = self.grows.checked_add(1).ok_or("too many grows")?;
            return Ok(None);
        }
        Ok(Some(self.imported + GROW_SLOT))
    }

    fn step(&mut self) {
        self.steps = self.steps.wrapping_add(1);
        if self.steps.is_multiple_of(PACE_EVERY) {
            (self.pace)();
        }
    }
}

/// The sections of a module, in order: id and body. The header must be
/// there; an error ends it.
fn sections_of(bytes: &[u8]) -> impl Iterator<Item = Result<(u8, &[u8]), &'static str>> {
    let mut module = Reader::new(bytes);
    let mut failed = module.take(8).is_err();
    let mut first = failed;
    core::iter::from_fn(move || {
        if first {
            first = false;
            return Some(Err("not a module"));
        }
        if failed || module.is_empty() {
            return None;
        }
        let section = next_section(&mut module);
        failed = section.is_err();
        Some(section)
    })
}

fn next_section<'a>(module: &mut Reader<'a>) -> Result<(u8, &'a [u8]), &'static str> {
    let id = module.byte()?;
    let len = module.u32()? as usize;
    Ok((id, module.take(len)?))
}

/// What the rewrite needs to know of a module before it starts.
#[derive(Default)]
struct Shape<'a> {
    types: u32,
    imported: u32,
    defined: u32,
    code: Option<&'a [u8]>,
}

/// One paced scan of the sections for the module's [`Shape`].
fn shape<'a>(bytes: &'a [u8], moves: &mut Moves) -> Result<Shape<'a>, &'static str> {
    let mut shape = Shape::default();
    for section in sections_of(bytes) {
        code::Map::step(moves);
        let (id, body) = section?;
        match id {
            1 => shape.types = Reader::new(body).u32()?,
            2 => shape.imported = sections::function_imports(body)?,
            3 => shape.defined = Reader::new(body).u32()?,
            10 => shape.code = Some(body),
            _ => {}
        }
    }
    Ok(shape)
}

/// Route the waits and grows of `bytes`, a module that passed
/// [`crate::validate`] as a WASI program (so it has the type, import and
/// function sections the added imports and helpers extend: it imports its
/// memory): `None` when it has none (it runs as it is). `pace` is
/// called every few thousand steps. `admit(bytes)` is asked whether the
/// rewrite may hold `bytes` more: before it counts the sites (one
/// instruction's copy at a time, twice the code section at most), then for
/// the output's [`bound`] (refused: an error, nothing written). A module
/// with no code asks nothing.
pub fn route(
    bytes: &[u8],
    pace: fn(),
    mut admit: impl FnMut(usize) -> bool,
) -> Result<Option<Routed>, &'static str> {
    let mut moves = Moves {
        imported: 0,
        functions: 0,
        types: 0,
        first_helper: 0,
        counting: true,
        grows: 0,
        steps: 0,
        pace,
    };
    let shape = shape(bytes, &mut moves)?;
    let functions = shape
        .imported
        .checked_add(shape.defined)
        .ok_or("too many functions")?;
    // Room for the added imports and the three helpers.
    moves.first_helper = functions
        .checked_add(IMPORTS)
        .filter(|first| first.checked_add(ADDED.len() as u32).is_some())
        .ok_or("too many functions")?;
    shape
        .types
        .checked_add(ADDED_TYPES)
        .ok_or("too many types")?;
    moves.imported = shape.imported;
    moves.functions = functions;
    moves.types = shape.types;
    let Some(code) = shape.code else {
        return Ok(None);
    };
    // The count holds one instruction's copy at a time, no larger than its
    // body (copied as it is), and the room for its length.
    if !admit(code.len().saturating_add(5).saturating_mul(2)) {
        return Err(NO_MEMORY);
    }
    let sites = bodies(code, None, 0, &mut moves)?;
    let grows = moves.grows;
    if sites == 0 && grows == 0 {
        return Ok(None);
    }
    let bound = bound(bytes.len(), sites.saturating_add(grows), shape.defined)
        .ok_or("a module too large to route")?;
    if !admit(bound) {
        return Err(NO_MEMORY);
    }
    moves.counting = false;
    let mut out = Vec::with_capacity(bound);
    out.extend_from_slice(&bytes[..8]);
    for section in sections_of(bytes) {
        code::Map::step(&mut moves);
        let (id, body) = section?;
        let at = out.len();
        out.push(id);
        let start = sized_start(&mut out);
        if section_into(id, body, &mut moves, &mut out)? {
            sized_end(&mut out, start)?;
        } else {
            out.truncate(at);
        }
    }
    // Within its bound, so `out` was never reallocated.
    debug_assert!(out.len() <= bound);
    Ok(Some(Routed {
        bytes: out,
        sites,
        grows,
        helpers: ADDED.len() as u32,
    }))
}

/// The most the routed module ever takes: the module; one byte more for
/// each byte that may hold a moved function index (every index is a byte
/// at least and grows by one at most); [`GROWTH_PER_SITE`] a site; four
/// for each body's length and each section's (a length is written in five
/// bytes, then shrunk: [`sized_end`]); [`GROWTH_FIXED`] for what is added.
fn bound(len: usize, sites: u32, defined: u32) -> Option<usize> {
    len.checked_mul(2)?
        .checked_add((sites as usize).checked_mul(GROWTH_PER_SITE)?)?
        .checked_add((defined as usize).checked_add(16)?.checked_mul(4)?)?
        .checked_add(GROWTH_FIXED)
}

/// Make room for a length (five bytes, the most a `u32` takes) before
/// what is written next; where that starts.
fn sized_start(out: &mut Vec<u8>) -> usize {
    out.extend([0; 5]);
    out.len()
}

/// Write the length of what was written since `start` in its room, in as
/// few bytes as it takes, and move what follows down to it.
fn sized_end(out: &mut Vec<u8>, start: usize) -> Result<(), &'static str> {
    let len = u32::try_from(out.len() - start).map_err(|_| "a section too large")?;
    let mut size = [0u8; 5];
    let mut used = 0;
    let mut rest = len;
    loop {
        let byte = (rest & 0x7f) as u8;
        rest >>= 7;
        size[used] = if rest == 0 { byte } else { byte | 0x80 };
        used += 1;
        if rest == 0 {
            break;
        }
    }
    let room = start - 5;
    out[room..room + used].copy_from_slice(&size[..used]);
    out.copy_within(start.., room + used);
    out.truncate(out.len() - (5 - used));
    Ok(())
}

/// Write section `id` rewritten to `out`; false for one that is dropped.
fn section_into(
    id: u8,
    body: &[u8],
    moves: &mut Moves,
    out: &mut Vec<u8>,
) -> Result<bool, &'static str> {
    let mut reader = Reader::new(body);
    let types = moves.types;
    match id {
        0 => {
            if reader.name()? == b"name" {
                return Ok(false);
            }
            out.extend_from_slice(body);
        }
        1 => type_section(&mut reader, types, out)?,
        2 => import_section(&mut reader, types, out)?,
        3 => function_section(&mut reader, types, out)?,
        10 => code_section(&mut reader, moves, out)?,
        4 | 6 | 7 | 8 | 9 => sections::indices(id, &mut reader, moves, out)?,
        _ => out.extend_from_slice(body),
    }
    Ok(true)
}

/// The code section: every body rewritten, then the helpers'.
fn code_section(
    section: &mut Reader<'_>,
    moves: &mut Moves,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    bodies(section.rest(), Some(out), ADDED.len() as u32, moves)?;
    for (_, kind) in ADDED {
        let body = helper(kind, moves.imported + slot(kind));
        put_u32(body.len() as u32, out);
        out.extend_from_slice(&body);
    }
    Ok(())
}

/// Read every body of a code section, writing each rewritten (its count
/// plus `extra` first) to `out` when there is one; the wait and notify
/// instructions seen.
fn bodies(
    section: &[u8],
    mut out: Option<&mut Vec<u8>>,
    extra: u32,
    moves: &mut Moves,
) -> Result<u32, &'static str> {
    let mut code = Reader::new(section);
    let count = code.u32()?;
    let counting = out.is_none();
    if let Some(out) = out.as_deref_mut() {
        put_u32(count.checked_add(extra).ok_or("too many functions")?, out);
    }
    let mut sites = 0u32;
    // Counting, one instruction's copy at a time is held here.
    let mut scratch = Vec::new();
    for _ in 0..count {
        // A body may have no instruction (`01 00`): a step each.
        code::Map::step(moves);
        let len = code.u32()? as usize;
        let mut body = Reader::new(code.take(len)?);
        let written = match out.as_deref_mut() {
            Some(out) => out,
            None => &mut scratch,
        };
        let start = sized_start(written);
        locals(&mut body, written, moves)?;
        while !body.is_empty() {
            code::instruction(&mut body, written, moves, &mut sites)?;
            code::Map::step(moves);
            if counting {
                written.truncate(start);
            }
        }
        if counting {
            written.clear();
        } else {
            sized_end(written, start)?;
        }
    }
    if !code.is_empty() {
        return Err("a code section longer than its bodies");
    }
    Ok(sites)
}

/// Copy a body's local declarations.
fn locals(body: &mut Reader<'_>, out: &mut Vec<u8>, moves: &mut Moves) -> Result<(), &'static str> {
    let groups = body.u32()?;
    put_u32(groups, out);
    for _ in 0..groups {
        code::Map::step(moves);
        put_u32(body.u32()?, out);
        let ty = body.byte()?;
        if !matches!(ty, 0x7f | 0x7e | 0x7d | 0x7c | 0x7b | 0x70 | 0x6f) {
            return Err("a local of a type the wait routing does not know");
        }
        out.push(ty);
    }
    Ok(())
}

/// Read a constant expression to its `end`, rewritten.
pub(crate) fn expr(
    code: &mut Reader<'_>,
    out: &mut Vec<u8>,
    moves: &mut Moves,
) -> Result<(), &'static str> {
    let mut sites = 0;
    loop {
        let flow = code::instruction(code, out, moves, &mut sites)?;
        code::Map::step(moves);
        if sites != 0 {
            return Err("a wait in a constant expression");
        }
        match flow {
            Flow::End => return Ok(()),
            Flow::Open => return Err("a block in a constant expression"),
            Flow::Other => {}
        }
    }
}
