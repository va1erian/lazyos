//! Waits the kernel sees (stage WA4b, docs/arch-abstraction-plan.md 5.3):
//! the loader's rewrite of a WASI program's `memory.atomic.wait32`,
//! `wait64` and `notify`.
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
//! The added imports come after the module's own, so every function index
//! from the first defined function on moves up by three: in `call`,
//! `return_call` and `ref.func`, exports, the start function, element
//! segments, and global and table initialisers (`sections`). An index past
//! the module's functions is refused rather than moved onto a helper. The
//! `name` section, whose indices would then be wrong, is dropped; other
//! custom sections stay. Every site is routed or the module is refused
//! (`code`): one left behind would block the CPU.
//!
//! **Cost.** Two passes over the module, a pace call every
//! [`PACE_EVERY`] steps (an instruction, a `br_table` target, an element
//! index). A site grows by at most [`GROWTH_PER_SITE`] bytes, so the
//! output's size is bounded once the sites are counted, and `admit` is
//! asked for that much (twice: a section is built, then copied) before any
//! of it is written.

use crate::code::{self, put_u32, Atomic, Flow};
use crate::reader::Reader;
use crate::sections;
use alloc::vec::Vec;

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

/// The imports the rewrite adds, in order (their types follow the
/// module's own, in the same order, then the helpers' three, and the
/// helpers follow the module's functions in the same order too).
pub(crate) const ADDED: [(&str, Atomic); 3] = [
    (WAIT32, Atomic::Wait32),
    (WAIT64, Atomic::Wait64),
    (NOTIFY, Atomic::Notify),
];

const I32: u8 = 0x7f;
const I64: u8 = 0x7e;
/// Steps between two calls of the pace.
const PACE_EVERY: u32 = 8_192;
/// The most a site grows: an `i32.const` of the offset (6 bytes) and a
/// `call` (6) replace an instruction of at least 4 bytes. A moved function
/// index grows by at most one byte, which a `call` (2 bytes at least)
/// covers twice over.
const GROWTH_PER_SITE: usize = 8;
/// What the added types, imports, functions and helpers take, at most.
const GROWTH_FIXED: usize = 512;

/// What [`route`] answers when `admit` refused its memory.
pub const NO_MEMORY: &str = "no memory to route the module's waits";

/// A module whose waits were routed to the kernel.
#[derive(Debug)]
pub struct Routed {
    /// The rewritten module.
    pub bytes: Vec<u8>,
    /// Wait and notify instructions routed.
    pub sites: u32,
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
            // Below `functions`, which `route` checked leaves room for 3.
            Ok(index + ADDED.len() as u32)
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

    fn step(&mut self) {
        self.steps = self.steps.wrapping_add(1);
        if self.steps.is_multiple_of(PACE_EVERY) {
            (self.pace)();
        }
    }
}

/// The sections of a module, in order: id and body.
fn split(bytes: &[u8]) -> Result<Vec<(u8, &[u8])>, &'static str> {
    let mut module = Reader::new(bytes);
    module.take(8)?;
    let mut out = Vec::new();
    while !module.is_empty() {
        let id = module.byte()?;
        let len = module.u32()? as usize;
        out.push((id, module.take(len)?));
    }
    Ok(out)
}

/// The leading count of section `id` (0 when there is none).
fn count_of(split: &[(u8, &[u8])], id: u8) -> Result<u32, &'static str> {
    match split.iter().find(|(at, _)| *at == id) {
        Some((_, body)) => Reader::new(body).u32(),
        None => Ok(0),
    }
}

/// Route the waits of `bytes`, a module that passed [`crate::validate`] as
/// a WASI program: `None` when it has none (it runs as it is). `pace` is
/// called every few thousand steps; `admit(bytes)` is asked, once the
/// sites are counted, whether the rewrite may hold `bytes` more (refused:
/// an error, nothing written).
pub fn route(
    bytes: &[u8],
    pace: fn(),
    admit: impl FnOnce(usize) -> bool,
) -> Result<Option<Routed>, &'static str> {
    let split = split(bytes)?;
    let types = count_of(&split, 1)?;
    let imported = match split.iter().find(|(id, _)| *id == 2) {
        Some((_, body)) => sections::function_imports(body)?,
        None => 0,
    };
    let defined = count_of(&split, 3)?;
    let functions = imported.checked_add(defined).ok_or("too many functions")?;
    // Room for the three imports and the three helpers.
    let first_helper = functions
        .checked_add(ADDED.len() as u32)
        .filter(|first| first.checked_add(ADDED.len() as u32).is_some())
        .ok_or("too many functions")?;
    types.checked_add(6).ok_or("too many types")?;
    let mut moves = Moves {
        imported,
        functions,
        types,
        first_helper,
        counting: true,
        steps: 0,
        pace,
    };
    let sites = match split.iter().find(|(id, _)| *id == 10) {
        Some((_, body)) => bodies(body, None, 0, &mut moves)?,
        None => 0,
    };
    if sites == 0 {
        return Ok(None);
    }
    let bound = (sites as usize)
        .checked_mul(GROWTH_PER_SITE)
        .and_then(|growth| growth.checked_add(GROWTH_FIXED))
        .and_then(|growth| growth.checked_add(bytes.len()))
        .ok_or("a module too large to route")?;
    if !admit(bound.saturating_mul(2)) {
        return Err(NO_MEMORY);
    }
    moves.counting = false;
    let mut out = Vec::with_capacity(bound);
    out.extend_from_slice(&bytes[..8]);
    let mut new = Vec::new();
    for &(id, body) in &split {
        new.clear();
        if !section(id, body, &mut moves, &mut new)? {
            continue;
        }
        out.push(id);
        put_u32(
            u32::try_from(new.len()).map_err(|_| "a section too large")?,
            &mut out,
        );
        out.extend_from_slice(&new);
    }
    Ok(Some(Routed {
        bytes: out,
        sites,
        helpers: ADDED.len() as u32,
    }))
}

/// Write section `id` rewritten to `out`; false for one that is dropped.
fn section(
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

/// The type section with the three imports' types, then the three
/// helpers', appended at `types` on.
fn type_section(
    section: &mut Reader<'_>,
    types: u32,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    section.u32()?;
    put_u32(types.checked_add(6).ok_or("too many types")?, out);
    out.extend_from_slice(section.rest());
    // The imports take the address as an `i64` (the offset added); in
    // [`ADDED`]'s order.
    out.extend([0x60, 3, I64, I32, I64, 1, I32]);
    out.extend([0x60, 3, I64, I64, I64, 1, I32]);
    out.extend([0x60, 2, I64, I32, 1, I32]);
    // The helpers take the instruction's operands, then its offset.
    out.extend([0x60, 4, I32, I32, I64, I32, 1, I32]);
    out.extend([0x60, 4, I32, I64, I64, I32, 1, I32]);
    out.extend([0x60, 3, I32, I32, I32, 1, I32]);
    Ok(())
}

/// The import section with the kernel's three wait functions appended.
fn import_section(
    section: &mut Reader<'_>,
    types: u32,
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let count = section.u32()?;
    put_u32(
        count
            .checked_add(ADDED.len() as u32)
            .ok_or("too many imports")?,
        out,
    );
    out.extend_from_slice(section.rest());
    for (at, (name, _)) in ADDED.iter().enumerate() {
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
fn function_section(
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
        put_u32(types + 3 + slot(kind), out);
    }
    Ok(())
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
    if let Some(out) = out.as_deref_mut() {
        put_u32(count.checked_add(extra).ok_or("too many functions")?, out);
    }
    let mut sites = 0u32;
    let mut new = Vec::new();
    for _ in 0..count {
        let len = code.u32()? as usize;
        let mut body = Reader::new(code.take(len)?);
        new.clear();
        locals(&mut body, &mut new)?;
        while !body.is_empty() {
            code::instruction(&mut body, &mut new, moves, &mut sites)?;
            code::Map::step(moves);
        }
        if let Some(out) = out.as_deref_mut() {
            put_u32(
                u32::try_from(new.len()).map_err(|_| "a body too large")?,
                out,
            );
            out.extend_from_slice(&new);
        }
    }
    if !code.is_empty() {
        return Err("a code section longer than its bodies");
    }
    Ok(sites)
}

/// Copy a body's local declarations.
fn locals(body: &mut Reader<'_>, out: &mut Vec<u8>) -> Result<(), &'static str> {
    let groups = body.u32()?;
    put_u32(groups, out);
    for _ in 0..groups {
        put_u32(body.u32()?, out);
        let ty = body.byte()?;
        if !matches!(ty, 0x7f | 0x7e | 0x7d | 0x7c | 0x7b | 0x70 | 0x6f) {
            return Err("a local of a type the wait routing does not know");
        }
        out.push(ty);
    }
    Ok(())
}

/// A helper's body: add the offset (its last parameter) to the address,
/// both as unsigned 64-bit numbers, call the kernel's `import`, and trap
/// on a negative answer, as the instruction traps.
fn helper(kind: Atomic, import: u32) -> Vec<u8> {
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
