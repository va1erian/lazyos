//! The contract on hand-built modules, and hostile bytes: every truncation
//! and many corruptions of a good module are refused or accepted without a
//! panic, and never read past the end.

use super::*;
use std::vec;
use std::vec::Vec;

const LIMITS: Limits = Limits {
    max_module_bytes: 1 << 20,
    max_memory_pages: 16_384,
};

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

/// The parts of a program module, each editable by a test.
struct Parts {
    types: Vec<u8>,
    imports: Vec<u8>,
    functions: Vec<u8>,
    memory: Vec<u8>,
    exports: Vec<u8>,
    extra: Vec<(u8, Vec<u8>)>,
}

impl Parts {
    fn good() -> Parts {
        // Type 0: the gate; type 1: () -> ().
        let mut types = vec![2, 0x60, 7];
        types.extend([I64; 7]);
        types.extend([1, I64, 0x60, 0, 0]);
        let mut imports = vec![1];
        name("lazyos", &mut imports);
        name("syscall", &mut imports);
        imports.extend([0, 0]);
        let mut exports = vec![2];
        name("memory", &mut exports);
        exports.extend([2, 0]);
        name("_start", &mut exports);
        exports.extend([0, 1]);
        Parts {
            types,
            imports,
            functions: vec![1, 1],
            memory: vec![1, 1, 17, 0x80, 0x80, 0x01],
            exports,
            extra: Vec::new(),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = b"\0asm\x01\0\0\0".to_vec();
        section(1, &self.types, &mut out);
        section(2, &self.imports, &mut out);
        section(3, &self.functions, &mut out);
        section(5, &self.memory, &mut out);
        section(7, &self.exports, &mut out);
        // Code: one body, no locals, `end`.
        section(10, &[1, 2, 0, 0x0b], &mut out);
        for (id, body) in &self.extra {
            section(*id, body, &mut out);
        }
        out
    }
}

#[test]
fn a_program_passes_with_its_memory() {
    let program = validate(&Parts::good().bytes(), LIMITS).unwrap();
    assert_eq!(program.min_pages, 17);
    assert_eq!(program.max_pages, 16_384);
    assert_eq!(program.initial_bytes(), 17 * 65_536);
    assert_eq!(program.max_bytes(), 1 << 30);
}

#[test]
fn every_function_needs_its_body() {
    let good = Parts::good().bytes();
    // Without the code section (its last 6 bytes) `_start` has no body.
    assert!(validate(&good[..good.len() - 6], LIMITS).is_err());
    // Two bodies for one function.
    let mut two = good[..good.len() - 6].to_vec();
    section(10, &[2, 2, 0, 0x0b, 2, 0, 0x0b], &mut two);
    assert!(validate(&two, LIMITS).is_err());
}

#[test]
fn custom_sections_are_skipped_anywhere() {
    let mut parts = Parts::good();
    let mut custom = Vec::new();
    name("name", &mut custom);
    custom.extend([1, 2, 3]);
    parts.extra.push((0, custom));
    assert!(validate(&parts.bytes(), LIMITS).is_ok());
}

#[test]
fn not_a_module() {
    assert!(validate(b"\x7fELF\x02\x01\x01\0", LIMITS).is_err());
    assert!(validate(b"\0asm\x02\0\0\0", LIMITS).is_err());
    assert!(validate(b"", LIMITS).is_err());
}

#[test]
fn the_size_cap_holds() {
    let bytes = Parts::good().bytes();
    let tight = Limits {
        max_module_bytes: bytes.len() - 1,
        ..LIMITS
    };
    assert_eq!(
        validate(&bytes, tight),
        Err("the module is larger than the loader allows")
    );
}

#[test]
fn imports_other_than_the_gate_are_refused() {
    let mut parts = Parts::good();
    parts.imports = vec![1];
    name("env", &mut parts.imports);
    name("syscall", &mut parts.imports);
    parts.imports.extend([0, 0]);
    assert!(validate(&parts.bytes(), LIMITS).is_err());

    let mut two = Parts::good();
    two.imports[0] = 2;
    assert!(validate(&two.bytes(), LIMITS).is_err());

    // The gate imported as a memory.
    let mut kind = Parts::good();
    let at = kind.imports.len() - 2;
    kind.imports[at] = 2;
    assert!(validate(&kind.bytes(), LIMITS).is_err());
}

#[test]
fn the_gate_must_have_its_type() {
    let mut parts = Parts::good();
    // Point the import at type 1, () -> ().
    let at = parts.imports.len() - 1;
    parts.imports[at] = 1;
    assert_eq!(
        validate(&parts.bytes(), LIMITS),
        Err("lazyos.syscall does not take seven i64 and return one")
    );
    // A type index past the section.
    parts.imports[at] = 9;
    assert!(validate(&parts.bytes(), LIMITS).is_err());
}

#[test]
fn memory_rules() {
    for memory in [
        vec![1, 0x00, 1],                   // no maximum
        vec![1, 0x03, 1, 2],                // shared
        vec![1, 0x05, 1, 2],                // 64-bit
        vec![1, 0x01, 3, 2],                // minimum above maximum
        vec![2, 0x01, 1, 2, 0x01, 1, 2],    // two memories
        vec![1, 0x01, 1, 0x81, 0x80, 0x01], // a maximum past the cap
    ] {
        let mut parts = Parts::good();
        parts.memory = memory.clone();
        assert!(validate(&parts.bytes(), LIMITS).is_err(), "{memory:?}");
    }
}

#[test]
fn exports_must_be_there_and_right() {
    let mut no_start = Parts::good();
    no_start.exports = vec![1];
    name("memory", &mut no_start.exports);
    no_start.exports.extend([2, 0]);
    assert_eq!(
        validate(&no_start.bytes(), LIMITS),
        Err("no `_start` export")
    );

    let mut start_is_gate = Parts::good();
    let at = start_is_gate.exports.len() - 1;
    start_is_gate.exports[at] = 0;
    assert!(validate(&start_is_gate.bytes(), LIMITS).is_err());

    let mut start_past = Parts::good();
    start_past.exports[at] = 5;
    assert!(validate(&start_past.bytes(), LIMITS).is_err());

    // `_start` of the gate's type.
    let mut wrong_type = Parts::good();
    wrong_type.functions = vec![1, 0];
    assert_eq!(
        validate(&wrong_type.bytes(), LIMITS),
        Err("`_start` takes or returns something")
    );

    let mut no_memory = Parts::good();
    no_memory.exports = vec![1];
    name("_start", &mut no_memory.exports);
    no_memory.exports.extend([0, 1]);
    assert!(validate(&no_memory.bytes(), LIMITS).is_err());
}

#[test]
fn a_start_section_and_bad_order_are_refused() {
    let mut start = Parts::good();
    start.extra.push((8, vec![1]));
    assert!(validate(&start.bytes(), LIMITS).is_err());
    // A second type section after the code: out of order.
    let mut order = Parts::good();
    order.extra.push((1, vec![0]));
    assert_eq!(
        validate(&order.bytes(), LIMITS),
        Err("a section out of order or repeated")
    );
    let mut unknown = Parts::good();
    unknown.extra.push((14, vec![]));
    assert!(validate(&unknown.bytes(), LIMITS).is_err());
}

#[test]
fn numbers_wider_than_32_bits_are_refused() {
    let mut reader = reader::Reader::new(&[0xff, 0xff, 0xff, 0xff, 0x0f]);
    assert_eq!(reader.u32(), Ok(u32::MAX));
    for bytes in [
        &[0xff, 0xff, 0xff, 0xff, 0x1f][..],
        &[0x80, 0x80, 0x80, 0x80, 0x80, 0x00][..],
        &[0x80][..],
    ] {
        assert!(reader::Reader::new(bytes).u32().is_err(), "{bytes:?}");
    }
}

#[test]
fn a_section_length_past_the_end_is_refused() {
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    bytes.extend([1, 0xff, 0xff, 0xff, 0xff, 0x0f, 0]);
    assert!(validate(&bytes, LIMITS).is_err());
}

#[test]
fn a_huge_count_is_refused_without_reading_it() {
    let mut parts = Parts::good();
    parts.types = vec![0xff, 0xff, 0xff, 0xff, 0x0f];
    assert!(validate(&parts.bytes(), LIMITS).is_err());
    let mut exports = Parts::good();
    exports.exports = vec![0xff, 0xff, 0xff, 0xff, 0x0f];
    assert!(validate(&exports.bytes(), LIMITS).is_err());
}

/// Every prefix of a good module, and every single-byte change of it, is
/// judged without a panic; no prefix passes but the one that stops before
/// the code section (the engine refuses functions without bodies; the
/// contract does not need them).
#[test]
fn hostile_bytes_soak() {
    let good = Parts::good().bytes();
    // No prefix is whole: even the one ending before the code section lacks
    // `_start`'s body.
    for len in 0..good.len() {
        assert!(validate(&good[..len], LIMITS).is_err(), "prefix {len}");
    }
    let mut accepted = 0;
    for at in 0..good.len() {
        for value in 0..=255u8 {
            let mut bytes = good.clone();
            bytes[at] = value;
            if validate(&bytes, LIMITS).is_ok() {
                accepted += 1;
            }
        }
    }
    // The good byte at each place, plus the few changes the contract allows
    // (a different memory size, a custom section's contents).
    assert!(accepted >= good.len(), "{accepted}");
}

/// A deterministic random walk: many corrupted modules, none panics.
#[test]
fn random_corruption_soak() {
    let good = Parts::good().bytes();
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..200_000 {
        let mut bytes = good.clone();
        for _ in 0..(next() % 4 + 1) {
            let at = (next() % bytes.len() as u64) as usize;
            bytes[at] = next() as u8;
        }
        let cut = (next() % (bytes.len() as u64 + 1)) as usize;
        let _ = validate(&bytes[..cut], LIMITS);
    }
}

/// A long export list is read with the pace called along the way, and the
/// module still passes.
#[test]
fn a_long_scan_is_paced() {
    use std::sync::atomic::{AtomicU32, Ordering};
    static PACED: AtomicU32 = AtomicU32::new(0);
    fn pace() {
        PACED.fetch_add(1, Ordering::Relaxed);
    }
    let mut parts = Parts::good();
    let extra = 20_000u32;
    let mut exports = Vec::new();
    leb(2 + extra, &mut exports);
    name("memory", &mut exports);
    exports.extend([2, 0]);
    name("_start", &mut exports);
    exports.extend([0, 1]);
    for at in 0..extra {
        name(&std::format!("e{at}"), &mut exports);
        exports.extend([0, 1]);
    }
    parts.exports = exports;
    assert!(crate::validate_paced(&parts.bytes(), LIMITS, pace).is_ok());
    assert!(PACED.load(Ordering::Relaxed) >= extra / 4_096);
}
