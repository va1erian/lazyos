//! The program contract of the WebAssembly kernel (stage WA2b of
//! docs/arch-abstraction-plan.md, section 5.2), checked on untrusted module
//! bytes before the host is asked to compile them.
//!
//! A LazyOS program on wasm32 is a module that imports exactly one function,
//! `lazyos.syscall` (seven `i64` parameters, an `i64` result: lazyos-sys's
//! `raw/wasm32.rs`), defines one memory with a declared maximum no larger
//! than the loader allows, exports that memory as `memory` and a function
//! `_start` taking and returning nothing, and has no start function (nothing
//! may run before the kernel calls `_start`). Everything else in the module
//! (code, data, tables, globals) is the engine's to validate when the host
//! compiles it; this check is the kernel's policy on what a program may ask
//! of it, and it reads every length against the bytes that are there, so a
//! hostile module is refused, never followed out of bounds.
//!
//! `no_std`, no allocation: the kernel links it on wasm32, the host tests
//! run it everywhere (`cargo test -p wasmprog`).

#![no_std]

#[cfg(test)]
extern crate std;

mod reader;
#[cfg(test)]
mod tests;

use reader::Reader;

/// The bytes of a WebAssembly page.
pub const PAGE_BYTES: u64 = 64 * 1024;

/// What the loader allows a module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The largest module, in bytes.
    pub max_module_bytes: usize,
    /// The largest memory a module may declare as its maximum, in pages.
    pub max_memory_pages: u32,
}

/// What the loader needs of a module that passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Program {
    /// The memory's initial size, in pages.
    pub min_pages: u32,
    /// The memory's declared maximum, in pages.
    pub max_pages: u32,
}

impl Program {
    /// The memory's initial size in bytes: where the break starts.
    pub fn initial_bytes(&self) -> u64 {
        u64::from(self.min_pages) * PAGE_BYTES
    }

    /// The memory's declared maximum in bytes.
    pub fn max_bytes(&self) -> u64 {
        u64::from(self.max_pages) * PAGE_BYTES
    }
}

/// The module that imports the syscall gate.
pub const IMPORT_MODULE: &str = "lazyos";
/// The gate's name.
pub const IMPORT_NAME: &str = "syscall";
/// The entry point the kernel calls.
pub const ENTRY: &str = "_start";
/// The memory export.
pub const MEMORY: &str = "memory";

const MAGIC: [u8; 4] = *b"\0asm";
const VERSION: [u8; 4] = [1, 0, 0, 0];
const I64: u8 = 0x7e;
/// Types a module may declare, more than any program needs and few enough
/// that a vector count cannot make the scan expensive.
const MAX_TYPES: u32 = 65_536;
/// Parameters or results of one type.
const MAX_ARITY: u32 = 1_000;

/// The sections, by id, in the order the specification fixes; custom
/// sections (id 0) may sit anywhere.
const ORDER: [u8; 13] = [1, 2, 3, 4, 5, 13, 6, 7, 8, 9, 12, 10, 11];

/// Entries read between two calls of a [`validate_paced`] pace.
const PACE_EVERY: u32 = 4_096;

/// Check `bytes` against the program contract under `limits`.
pub fn validate(bytes: &[u8], limits: Limits) -> Result<Program, &'static str> {
    validate_paced(bytes, limits, || {})
}

/// [`validate`], calling `pace` every few thousand entries of the long
/// scans: a kernel that validates with interrupts off takes them there
/// (`latency::window::poll_point`).
pub fn validate_paced(bytes: &[u8], limits: Limits, pace: fn()) -> Result<Program, &'static str> {
    if bytes.len() > limits.max_module_bytes {
        return Err("the module is larger than the loader allows");
    }
    let mut module = Reader::new(bytes);
    if module.take(4)? != MAGIC {
        return Err("not a WebAssembly module (no \\0asm magic)");
    }
    if module.take(4)? != VERSION {
        return Err("not a version 1 WebAssembly module");
    }
    let mut seen = Seen {
        pace: Some(pace),
        ..Seen::default()
    };
    let mut last = 0usize;
    while !module.is_empty() {
        let id = module.byte()?;
        let len = module.u32()? as usize;
        let body = module.take(len)?;
        if id != 0 {
            let rank = ORDER
                .iter()
                .position(|&known| known == id)
                .ok_or("an unknown section")?
                + 1;
            if rank <= last {
                return Err("a section out of order or repeated");
            }
            last = rank;
        }
        section(id, Reader::new(body), &mut seen, limits)?;
    }
    seen.finish()
}

/// What the sections said so far.
#[derive(Default)]
struct Seen<'a> {
    /// The type section, to read a function's type by index.
    types: Option<&'a [u8]>,
    type_count: u32,
    import_type: Option<u32>,
    /// The function section: the type index of each defined function.
    functions: Option<&'a [u8]>,
    function_count: u32,
    /// The code section's body count (0 without one): one per defined
    /// function, or the engine refuses the module.
    code_count: u32,
    memory: Option<Program>,
    entry: Option<u32>,
    memory_exported: bool,
    /// Called every [`PACE_EVERY`] entries of a scan.
    pace: Option<fn()>,
}

impl Seen<'_> {
    /// The pace, at every [`PACE_EVERY`]th entry `at` of a scan.
    fn pace(&self, at: u32) {
        if at % PACE_EVERY == PACE_EVERY - 1 {
            if let Some(pace) = self.pace {
                pace();
            }
        }
    }

    fn finish(self) -> Result<Program, &'static str> {
        let import = self.import_type.ok_or("no lazyos.syscall import")?;
        if !is_gate(self.type_at(import)?)? {
            return Err("lazyos.syscall does not take seven i64 and return one");
        }
        if self.code_count != self.function_count {
            return Err("the code section does not hold one body per function");
        }
        let memory = self.memory.ok_or("no memory of its own")?;
        if !self.memory_exported {
            return Err("the memory is not exported as `memory`");
        }
        let entry = self.entry.ok_or("no `_start` export")?;
        // Function index 0 is the import; defined functions follow.
        let defined = entry
            .checked_sub(1)
            .ok_or("`_start` is the syscall import")?;
        let type_index = self.function_type(defined)?;
        if !is_nullary(self.type_at(type_index)?)? {
            return Err("`_start` takes or returns something");
        }
        Ok(memory)
    }

    /// The bytes of type `index` (from its `0x60`).
    fn type_at(&self, index: u32) -> Result<Reader<'_>, &'static str> {
        if index >= self.type_count {
            return Err("a type index past the type section");
        }
        let mut types = Reader::new(self.types.ok_or("no type section")?);
        types.u32()?;
        for at in 0..index {
            self.pace(at);
            skip_type(&mut types)?;
        }
        Ok(types)
    }

    /// The type index of defined function `index`.
    fn function_type(&self, index: u32) -> Result<u32, &'static str> {
        if index >= self.function_count {
            return Err("`_start` names no function");
        }
        let mut functions = Reader::new(self.functions.ok_or("no function section")?);
        functions.u32()?;
        for at in 0..index {
            self.pace(at);
            functions.u32()?;
        }
        functions.u32()
    }
}

/// Read one section's body into `seen`.
fn section<'a>(
    id: u8,
    mut body: Reader<'a>,
    seen: &mut Seen<'a>,
    limits: Limits,
) -> Result<(), &'static str> {
    match id {
        0 => {
            // A custom section: its name must be there; the rest is opaque.
            body.name()?;
            return Ok(());
        }
        1 => types(&mut body, seen)?,
        2 => imports(&mut body, seen)?,
        3 => functions(&mut body, seen)?,
        10 => {
            // The bodies are the engine's to check; their count is ours.
            seen.code_count = body.u32()?;
            return Ok(());
        }
        4 | 6 | 9 | 11 | 12 => return Ok(()),
        5 => memories(&mut body, seen, limits)?,
        7 => exports(&mut body, seen)?,
        8 => return Err("a start function runs before the kernel calls `_start`"),
        13 => return Err("exception tags are not part of the program contract"),
        _ => return Err("an unknown section"),
    }
    if !body.is_empty() {
        return Err("a section longer than its contents");
    }
    Ok(())
}

fn types<'a>(body: &mut Reader<'a>, seen: &mut Seen<'a>) -> Result<(), &'static str> {
    seen.types = Some(body.rest());
    let count = body.u32()?;
    if count > MAX_TYPES {
        return Err("too many types");
    }
    for at in 0..count {
        seen.pace(at);
        skip_type(body)?;
    }
    seen.type_count = count;
    Ok(())
}

/// Step over one function type, checking its shape.
fn skip_type(types: &mut Reader<'_>) -> Result<(), &'static str> {
    if types.byte()? != 0x60 {
        return Err("a type that is not a function type");
    }
    for _ in 0..2 {
        let arity = types.u32()?;
        if arity > MAX_ARITY {
            return Err("a function type with too many values");
        }
        for _ in 0..arity {
            if !matches!(
                types.byte()?,
                0x7f | 0x7e | 0x7d | 0x7c | 0x7b | 0x70 | 0x6f
            ) {
                return Err("a value type the program contract does not know");
            }
        }
    }
    Ok(())
}

/// Whether the type at `ty` is the gate's: seven `i64`, one `i64`.
fn is_gate(mut ty: Reader<'_>) -> Result<bool, &'static str> {
    ty.byte()?;
    Ok(ty.u32()? == 7
        && ty.take(7)?.iter().all(|&v| v == I64)
        && ty.u32()? == 1
        && ty.byte()? == I64)
}

/// Whether the type at `ty` takes and returns nothing.
fn is_nullary(mut ty: Reader<'_>) -> Result<bool, &'static str> {
    ty.byte()?;
    Ok(ty.u32()? == 0 && ty.u32()? == 0)
}

fn imports(body: &mut Reader<'_>, seen: &mut Seen<'_>) -> Result<(), &'static str> {
    if body.u32()? != 1 {
        return Err("a program imports exactly one thing, lazyos.syscall");
    }
    let module = body.name()?;
    let name = body.name()?;
    if module != IMPORT_MODULE.as_bytes() || name != IMPORT_NAME.as_bytes() {
        return Err("an import other than lazyos.syscall");
    }
    if body.byte()? != 0 {
        return Err("lazyos.syscall is imported as something other than a function");
    }
    seen.import_type = Some(body.u32()?);
    Ok(())
}

fn functions<'a>(body: &mut Reader<'a>, seen: &mut Seen<'a>) -> Result<(), &'static str> {
    seen.functions = Some(body.rest());
    let count = body.u32()?;
    for at in 0..count {
        seen.pace(at);
        if body.u32()? >= seen.type_count {
            return Err("a function of a type past the type section");
        }
    }
    seen.function_count = count;
    Ok(())
}

fn memories(
    body: &mut Reader<'_>,
    seen: &mut Seen<'_>,
    limits: Limits,
) -> Result<(), &'static str> {
    if body.u32()? != 1 {
        return Err("a program defines exactly one memory");
    }
    // 0x01: a minimum and a maximum; no maximum (0x00), shared (0x03) and
    // 64-bit (0x04 and up) memories are refused.
    if body.byte()? != 0x01 {
        return Err("the memory must be unshared, 32-bit and declare a maximum");
    }
    let min_pages = body.u32()?;
    let max_pages = body.u32()?;
    if min_pages > max_pages {
        return Err("the memory's minimum is above its maximum");
    }
    if max_pages > limits.max_memory_pages {
        return Err("the memory's maximum is larger than the loader allows");
    }
    seen.memory = Some(Program {
        min_pages,
        max_pages,
    });
    Ok(())
}

fn exports(body: &mut Reader<'_>, seen: &mut Seen<'_>) -> Result<(), &'static str> {
    let count = body.u32()?;
    for at in 0..count {
        seen.pace(at);
        let name = body.name()?;
        let kind = body.byte()?;
        let index = body.u32()?;
        match (name, kind) {
            (n, 0) if n == ENTRY.as_bytes() => seen.entry = Some(index),
            (n, 2) if n == MEMORY.as_bytes() => {
                if index != 0 {
                    return Err("`memory` exports no memory the module defines");
                }
                seen.memory_exported = true;
            }
            (n, _) if n == ENTRY.as_bytes() || n == MEMORY.as_bytes() => {
                return Err("`_start` or `memory` exported as the wrong kind")
            }
            _ => {}
        }
    }
    Ok(())
}
