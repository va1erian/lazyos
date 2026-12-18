//! The import section: what a program asks of the kernel. Each import must
//! be one the kernel serves, with its exact type, and none twice: the
//! native gate (`lazyos.syscall`), a WASI function (`libs/wasiabi`'s
//! table), or a WASI program's shared memory (`env.memory`).

use super::{is_gate, limits_of, Limits, Reader, Seen, IMPORT_MODULE, IMPORT_NAME, MEMORY_IMPORT};

/// More imports than any program needs (the gate, every WASI function and
/// the memory), few enough that a count cannot make the scan expensive.
const MAX_IMPORTS: u32 = 64;
/// A shared memory with a maximum: the one kind a WASI program imports.
const SHARED_WITH_MAX: u8 = 0x03;

/// What the import section named.
#[derive(Default)]
pub(crate) struct Imported {
    /// Functions imported: they come first in the function index space.
    pub(crate) functions: u32,
    /// The native gate's type index, if imported.
    pub(crate) gate: Option<u32>,
    /// The WASI functions imported, one bit each by number.
    pub(crate) wasi: u64,
    /// The imported memory's minimum and maximum pages.
    pub(crate) memory: Option<(u32, u32)>,
}

impl Imported {
    /// Whether the module imports anything only a WASI program may.
    pub(crate) fn is_wasi(&self) -> bool {
        self.wasi != 0 || self.memory.is_some()
    }
}

/// Read the import section into `seen`.
pub(crate) fn read(
    body: &mut Reader<'_>,
    seen: &mut Seen<'_>,
    limits: Limits,
) -> Result<(), &'static str> {
    let count = body.u32()?;
    if count > MAX_IMPORTS {
        return Err("more imports than any program needs");
    }
    for _ in 0..count {
        let module = body.name()?;
        let name = body.name()?;
        match body.byte()? {
            0 => function(module, name, body.u32()?, seen)?,
            2 => memory(module, name, body, seen, limits)?,
            _ => return Err("an import that is neither a function nor the memory"),
        }
    }
    Ok(())
}

/// A function import of type `ty`.
fn function(module: &[u8], name: &[u8], ty: u32, seen: &mut Seen<'_>) -> Result<(), &'static str> {
    if module == IMPORT_MODULE.as_bytes() && name == IMPORT_NAME.as_bytes() {
        if seen.imports.gate.replace(ty).is_some() {
            return Err("lazyos.syscall imported twice");
        }
        if !is_gate(seen.type_at(ty)?)? {
            return Err("lazyos.syscall does not take seven i64 and return one");
        }
    } else {
        let nr = wasiabi::find(module, name).ok_or("an import the kernel does not serve")?;
        let bit = 1u64 << nr;
        if seen.imports.wasi & bit != 0 {
            return Err("a WASI function imported twice");
        }
        seen.imports.wasi |= bit;
        if !is_func(seen.type_at(ty)?, &wasiabi::FUNCS[nr])? {
            return Err("a WASI import of the wrong type");
        }
    }
    seen.imports.functions += 1;
    Ok(())
}

/// Whether the type at `ty` is exactly `func`'s.
fn is_func(mut ty: Reader<'_>, func: &wasiabi::Func) -> Result<bool, &'static str> {
    ty.byte()?;
    let params = ty.u32()? as usize;
    if params != func.params.len() {
        return Ok(false);
    }
    for want in func.params {
        if ty.byte()? != want.code() {
            return Ok(false);
        }
    }
    let results = ty.u32()?;
    if !func.returns {
        return Ok(results == 0);
    }
    Ok(results == 1 && ty.byte()? == wasiabi::Val::I32.code())
}

/// A memory import: a WASI program's shared memory.
fn memory(
    module: &[u8],
    name: &[u8],
    body: &mut Reader<'_>,
    seen: &mut Seen<'_>,
    limits: Limits,
) -> Result<(), &'static str> {
    if (module, name) != (MEMORY_IMPORT.0.as_bytes(), MEMORY_IMPORT.1.as_bytes()) {
        return Err("a memory imported from anywhere but env.memory");
    }
    // 0x03: shared, with a maximum (a shared memory must declare one);
    // unshared, unbounded and 64-bit memories are refused.
    if body.byte()? != SHARED_WITH_MAX {
        return Err("the imported memory must be shared, 32-bit and declare a maximum");
    }
    let memory = limits_of(body, limits)?;
    if seen.imports.memory.replace(memory).is_some() {
        return Err("two memories imported");
    }
    Ok(())
}
