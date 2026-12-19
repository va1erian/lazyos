//! The type and function lookups step from a checkpoint (`marks`), not
//! from entry 0: a module with the most types the contract allows, whose
//! imports' types sit at the end, and one whose `_start` is the last of
//! many functions, pass with a bounded number of steps, and every lookup
//! still finds the entry a scan from the start would.

use super::*;
use std::vec;
use std::vec::Vec;

fn leb(mut value: u32, out: &mut Vec<u8>) {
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

fn name(text: &str, out: &mut Vec<u8>) {
    leb(text.len() as u32, out);
    out.extend_from_slice(text.as_bytes());
}

fn section(id: u8, body: &[u8], out: &mut Vec<u8>) {
    out.push(id);
    leb(body.len() as u32, out);
    out.extend_from_slice(body);
}

const LIMITS: Limits = Limits {
    max_module_bytes: 4 << 20,
    max_memory_pages: 16_384,
};

/// A WASI module with `types` types: `() -> ()` everywhere but the last
/// `imported`, which are the types of the first `imported` WASI functions,
/// each imported; then `functions` defined functions of type 0, `_start`
/// the last of them.
fn module(types: u32, imported: usize, functions: u32) -> Vec<u8> {
    let funcs = &wasiabi::FUNCS[..imported];
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    let mut body = Vec::new();
    leb(types, &mut body);
    for _ in 0..types as usize - funcs.len() {
        body.extend([0x60, 0, 0]);
    }
    for func in funcs {
        body.push(0x60);
        leb(func.params.len() as u32, &mut body);
        body.extend(func.params.iter().map(|val| val.code()));
        body.extend(if func.returns { vec![1, I32] } else { vec![0] });
    }
    section(1, &body, &mut out);
    let mut body = Vec::new();
    leb(funcs.len() as u32 + 1, &mut body);
    name("env", &mut body);
    name("memory", &mut body);
    body.extend([2, 0x03, 17, 0x80, 0x80, 0x01]);
    for (at, func) in funcs.iter().enumerate() {
        name(func.module, &mut body);
        name(func.name, &mut body);
        body.push(0);
        leb(types - funcs.len() as u32 + at as u32, &mut body);
    }
    section(2, &body, &mut out);
    let mut body = Vec::new();
    leb(functions, &mut body);
    body.extend(core::iter::repeat_n(0, functions as usize));
    section(3, &body, &mut out);
    let mut body = vec![2];
    name("memory", &mut body);
    body.extend([2, 0]);
    name("_start", &mut body);
    body.push(0);
    leb(funcs.len() as u32 + functions - 1, &mut body);
    section(7, &body, &mut out);
    let mut body = Vec::new();
    leb(functions, &mut body);
    for _ in 0..functions {
        body.extend([2, 0, 0x0b]);
    }
    section(10, &body, &mut out);
    out
}

#[test]
fn the_most_types_and_their_imports_pass_in_bounded_steps() {
    let imported = 32;
    let bytes = module(MAX_TYPES, imported, 1);
    let before = SKIPS.with(|skips| skips.get());
    let program = validate(&bytes, LIMITS).expect("the module passes");
    let skips = SKIPS.with(|skips| skips.get()) - before;
    assert_eq!(program.kind, Kind::Wasi);
    // One scan of the section, then at most a stride per lookup (the
    // import types and `_start`'s). A scan from 0 per import took over
    // two million.
    let stride = MAX_TYPES.div_ceil(256);
    let bound = u64::from(MAX_TYPES) + (imported as u64 + 1) * u64::from(stride);
    assert!(
        skips <= bound,
        "{skips} steps over types, more than {bound}"
    );
}

#[test]
fn a_last_start_among_many_functions_is_found() {
    let bytes = module(8, 2, 200_000);
    let program = validate(&bytes, LIMITS).expect("the module passes");
    assert_eq!(program.kind, Kind::Wasi);
}

#[test]
fn every_lookup_matches_a_scan_from_the_start() {
    let types = 1_000;
    let bytes = module(types, 4, 3);
    // The type section's body, as `types` keeps it.
    let mut reader = Reader::new(&bytes[8..]);
    assert_eq!(reader.byte().unwrap(), 1);
    let len = reader.u32().unwrap() as usize;
    let section_bytes = reader.take(len).unwrap();
    let mut seen = Seen::default();
    super::types(&mut Reader::new(section_bytes), &mut seen).unwrap();
    assert!(seen.type_marks.stride() > 1);
    let mut scan = Reader::new(section_bytes);
    scan.u32().unwrap();
    for index in 0..types {
        let found = seen.type_at(index).unwrap();
        assert_eq!(found.rest(), scan.rest(), "type {index}");
        skip_type(&mut scan).unwrap();
    }
    assert!(seen.type_at(types).is_err());
}
