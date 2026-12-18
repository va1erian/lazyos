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
//! host compiles the module: each becomes a call of a small helper the
//! rewrite appends, which adds the instruction's static offset and calls
//! one of three kernel imports it adds ([`WAIT32`], [`WAIT64`], [`NOTIFY`],
//! from [`MODULE`]); the kernel parks the thread on its futex queue and
//! gives the CPU to another. A helper traps (`unreachable`) when the
//! kernel answers that the address was out of bounds or unaligned, as the
//! instruction would have.
//!
//! The added imports come after the module's own, so every function index
//! from the first defined function on moves up by three: in `call`,
//! `return_call` and `ref.func`, exports, the start function, element
//! segments, and global and table initialisers (`sections`). The `name`
//! section, whose indices would then be wrong, is dropped; other custom
//! sections stay. Every site is routed or the module is refused (`code`):
//! one left behind would block the CPU.

use crate::code::{self, put_u32, Atomic, Flow, Site};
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
/// module's own, in the same order, then the helpers' three).
pub(crate) const ADDED: [(&str, Atomic); 3] = [
    (WAIT32, Atomic::Wait32),
    (WAIT64, Atomic::Wait64),
    (NOTIFY, Atomic::Notify),
];

const I32: u8 = 0x7f;
const I64: u8 = 0x7e;
/// Instructions read between two calls of the pace.
const PACE_EVERY: u32 = 8_192;

/// A module whose waits were routed to the kernel.
#[derive(Debug)]
pub struct Routed {
    /// The rewritten module.
    pub bytes: Vec<u8>,
    /// Wait and notify instructions routed.
    pub sites: u32,
    /// Helpers added (one per kind of instruction and offset).
    pub helpers: u32,
}

/// The position of `kind` in [`ADDED`]: its import's and its types' place.
pub(crate) fn slot(kind: Atomic) -> u32 {
    match kind {
        Atomic::Wait32 => 0,
        Atomic::Wait64 => 1,
        Atomic::Notify => 2,
    }
}

/// How the rewrite moves indices, and the sites it found.
pub(crate) struct Moves {
    /// Functions the module imports: indices below stay.
    imported: u32,
    /// The first helper's index, once counted.
    first_helper: u32,
    /// Every kind and offset seen, sorted and unique.
    pub(crate) sites: Vec<Site>,
    counting: bool,
    /// Instructions read, for the pace.
    steps: u32,
    pace: fn(),
}

impl Moves {
    /// One more instruction read: the pace every [`PACE_EVERY`].
    pub(crate) fn step(&mut self) {
        self.steps = self.steps.wrapping_add(1);
        if self.steps.is_multiple_of(PACE_EVERY) {
            (self.pace)();
        }
    }
}

impl code::Map for Moves {
    fn func(&self, index: u32) -> u32 {
        if self.counting || index < self.imported {
            index
        } else {
            index + ADDED.len() as u32
        }
    }

    fn helper(&mut self, site: Site) -> Option<u32> {
        if self.counting {
            if let Err(at) = self.sites.binary_search(&site) {
                self.sites.insert(at, site);
            }
            return None;
        }
        let at = self.sites.binary_search(&site).ok()?;
        Some(self.first_helper + at as u32)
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
/// called every few thousand instructions.
pub fn route(bytes: &[u8], pace: fn()) -> Result<Option<Routed>, &'static str> {
    let split = split(bytes)?;
    let types = count_of(&split, 1)?;
    let imported = match split.iter().find(|(id, _)| *id == 2) {
        Some((_, body)) => sections::function_imports(body)?,
        None => 0,
    };
    let defined = count_of(&split, 3)?;
    let mut moves = Moves {
        imported,
        first_helper: 0,
        sites: Vec::new(),
        counting: true,
        steps: 0,
        pace,
    };
    let sites = match split.iter().find(|(id, _)| *id == 10) {
        Some((_, body)) => bodies(body, &mut Vec::new(), &mut moves)?,
        None => 0,
    };
    if sites == 0 {
        return Ok(None);
    }
    moves.counting = false;
    moves.first_helper = imported
        .checked_add(ADDED.len() as u32)
        .and_then(|n| n.checked_add(defined))
        .ok_or("too many functions")?;
    let mut out = bytes[..8].to_vec();
    for &(id, body) in &split {
        let mut new = Vec::new();
        if !section(id, body, types, &mut moves, &mut new)? {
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
        helpers: moves.sites.len() as u32,
    }))
}

/// Write section `id` rewritten to `out`; false for one that is dropped.
fn section(
    id: u8,
    body: &[u8],
    types: u32,
    moves: &mut Moves,
    out: &mut Vec<u8>,
) -> Result<bool, &'static str> {
    let mut reader = Reader::new(body);
    match id {
        0 => {
            if reader.name()? == b"name" {
                return Ok(false);
            }
            out.extend_from_slice(body);
        }
        1 => type_section(&mut reader, types, out)?,
        2 => import_section(&mut reader, types, out)?,
        3 => function_section(&mut reader, types, &moves.sites, out)?,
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
    // The imports take the address as an `i64` (the offset added), the
    // helpers as the instruction's `i32`; in [`ADDED`]'s order.
    for address in [I64, I32] {
        out.extend([0x60, 3, address, I32, I64, 1, I32]);
        out.extend([0x60, 3, address, I64, I64, 1, I32]);
        out.extend([0x60, 2, address, I32, 1, I32]);
    }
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

/// The function section with one entry per helper, of its kind's type.
fn function_section(
    section: &mut Reader<'_>,
    types: u32,
    sites: &[Site],
    out: &mut Vec<u8>,
) -> Result<(), &'static str> {
    let count = section.u32()?;
    put_u32(
        count
            .checked_add(sites.len() as u32)
            .ok_or("too many functions")?,
        out,
    );
    out.extend_from_slice(section.rest());
    for &(kind, _) in sites {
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
    let mut bodies_out = Vec::new();
    bodies(section.rest(), &mut bodies_out, moves)?;
    let mut tail = Reader::new(&bodies_out);
    let count = tail.u32()?;
    put_u32(count + moves.sites.len() as u32, out);
    out.extend_from_slice(tail.rest());
    for &(kind, offset) in &moves.sites {
        let body = helper(kind, offset, moves.imported + slot(kind));
        put_u32(body.len() as u32, out);
        out.extend_from_slice(&body);
    }
    Ok(())
}

/// Read every body of a code section, writing each rewritten (count
/// first) to `out`; the wait and notify instructions seen.
fn bodies(section: &[u8], out: &mut Vec<u8>, moves: &mut Moves) -> Result<u32, &'static str> {
    let mut code = Reader::new(section);
    let count = code.u32()?;
    put_u32(count, out);
    let mut sites = 0;
    let mut new = Vec::new();
    for _ in 0..count {
        let len = code.u32()? as usize;
        let mut body = Reader::new(code.take(len)?);
        new.clear();
        locals(&mut body, &mut new)?;
        while !body.is_empty() {
            code::instruction(&mut body, &mut new, moves, &mut sites)?;
            moves.step();
        }
        put_u32(
            u32::try_from(new.len()).map_err(|_| "a body too large")?,
            out,
        );
        out.extend_from_slice(&new);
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

/// A helper's body: add `offset` to the address, call the kernel's
/// `import`, and trap on a negative answer, as the instruction traps.
fn helper(kind: Atomic, offset: u32, import: u32) -> Vec<u8> {
    // Parameters: the address, the expected value or count, the timeout
    // (not for a notify); then one `i32` local for the answer.
    let answer: u8 = if kind == Atomic::Notify { 2 } else { 3 };
    let mut body = Vec::from([1, 1, I32]);
    body.extend([0x20, 0, 0xad]); // local.get 0; i64.extend_i32_u
    if offset != 0 {
        body.push(0x42); // i64.const offset
        put_i64(i64::from(offset), &mut body);
        body.push(0x7c); // i64.add
    }
    for param in 1..answer {
        body.extend([0x20, param]);
    }
    body.push(0x10);
    put_u32(import, &mut body);
    // local.tee; i32.const 0; i32.lt_s; if; unreachable; end; local.get; end
    body.extend([0x22, answer, 0x41, 0, 0x48, 0x04, 0x40, 0x00, 0x0b]);
    body.extend([0x20, answer, 0x0b]);
    body
}

/// Write `value` as signed LEB128.
fn put_i64(mut value: i64, out: &mut Vec<u8>) {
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

/// Read a constant expression to its `end`, rewritten.
pub(crate) fn expr(
    code: &mut Reader<'_>,
    out: &mut Vec<u8>,
    moves: &mut Moves,
) -> Result<(), &'static str> {
    let mut sites = 0;
    loop {
        let flow = code::instruction(code, out, moves, &mut sites)?;
        moves.step();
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
