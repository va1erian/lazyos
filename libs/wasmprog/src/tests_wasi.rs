//! The WASI contract (stage WA4a) on hand-built modules shaped as
//! `wasm32-wasip1-threads` links them: an imported shared memory, preview 1
//! imports, a start function, `wasi_thread_start`; and hostile bytes.

use super::*;
use std::string::{String, ToString};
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

/// Types: 0 `(i32, i32) -> i32` (`args_get`), 1 `() -> ()`, 2 `(i32) -> ()`
/// (`proc_exit`), 3 `(i32, i32) -> ()` (the thread entry), 4 the gate.
fn types() -> Vec<u8> {
    let mut types = vec![5];
    types.extend([0x60, 2, I32, I32, 1, I32]);
    types.extend([0x60, 0, 0]);
    types.extend([0x60, 1, I32, 0]);
    types.extend([0x60, 2, I32, I32, 0]);
    types.extend([0x60, 7]);
    types.extend([I64; 7]);
    types.extend([1, I64]);
    types
}

/// One import, as `(module, name, kind, rest)`.
fn import(module: &str, field: &str, kind: u8, rest: &[u8], out: &mut Vec<u8>) {
    name(module, out);
    name(field, out);
    out.push(kind);
    out.extend_from_slice(rest);
}

/// The parts of a WASI program module, each editable by a test.
struct Wasi {
    imports: Vec<(String, String, u8, Vec<u8>)>,
    functions: Vec<u8>,
    memory: Option<Vec<u8>>,
    exports: Vec<(String, u8, u32)>,
    start: Option<u32>,
}

impl Wasi {
    fn good() -> Wasi {
        let s = |text: &str| text.to_string();
        Wasi {
            imports: vec![
                (s("env"), s("memory"), 2, vec![0x03, 17, 0x80, 0x80, 0x01]),
                (s("wasi_snapshot_preview1"), s("args_get"), 0, vec![0]),
                (s("wasi_snapshot_preview1"), s("proc_exit"), 0, vec![2]),
            ],
            // `_start` (function 2) and `wasi_thread_start` (function 3).
            functions: vec![1, 3],
            memory: None,
            exports: vec![
                (s("memory"), 2, 0),
                (s("_start"), 0, 2),
                (s("wasi_thread_start"), 0, 3),
            ],
            start: Some(2),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = b"\0asm\x01\0\0\0".to_vec();
        section(1, &types(), &mut out);
        let mut imports = Vec::new();
        leb(self.imports.len() as u32, &mut imports);
        for (module, field, kind, rest) in &self.imports {
            import(module, field, *kind, rest, &mut imports);
        }
        section(2, &imports, &mut out);
        let mut functions = Vec::new();
        leb(self.functions.len() as u32, &mut functions);
        functions.extend(&self.functions);
        section(3, &functions, &mut out);
        if let Some(memory) = &self.memory {
            section(5, memory, &mut out);
        }
        let mut exports = Vec::new();
        leb(self.exports.len() as u32, &mut exports);
        for (field, kind, index) in &self.exports {
            name(field, &mut exports);
            exports.push(*kind);
            leb(*index, &mut exports);
        }
        section(7, &exports, &mut out);
        if let Some(start) = self.start {
            let mut body = Vec::new();
            leb(start, &mut body);
            section(8, &body, &mut out);
        }
        // Code: one empty body per function.
        let mut code = Vec::new();
        leb(self.functions.len() as u32, &mut code);
        for _ in &self.functions {
            code.extend([2, 0, 0x0b]);
        }
        section(10, &code, &mut out);
        out
    }
}

#[test]
fn a_wasi_program_passes() {
    let program = validate(&Wasi::good().bytes(), LIMITS).unwrap();
    assert_eq!(program.kind, Kind::Wasi);
    assert_eq!((program.min_pages, program.max_pages), (17, 16_384));
}

#[test]
fn the_gate_may_sit_beside_wasi() {
    let mut parts = Wasi::good();
    parts
        .imports
        .push(("lazyos".into(), "syscall".into(), 0, vec![4]));
    // The gate is function 3 now: the entry points move up by one.
    parts.exports[1].2 = 3;
    parts.exports[2].2 = 4;
    parts.start = Some(3);
    assert_eq!(validate(&parts.bytes(), LIMITS).unwrap().kind, Kind::Wasi);
}

#[test]
fn only_served_imports_of_their_type() {
    let mut unknown = Wasi::good();
    unknown.imports[1].1 = "fd_mystery".into();
    assert_eq!(
        validate(&unknown.bytes(), LIMITS),
        Err("an import the kernel does not serve")
    );
    let mut wrong_type = Wasi::good();
    wrong_type.imports[1].3 = vec![1];
    assert_eq!(
        validate(&wrong_type.bytes(), LIMITS),
        Err("a WASI import of the wrong type")
    );
    let mut twice = Wasi::good();
    twice.imports[2] = twice.imports[1].clone();
    assert_eq!(
        validate(&twice.bytes(), LIMITS),
        Err("a WASI function imported twice")
    );
    let mut table = Wasi::good();
    table.imports[1].2 = 1;
    assert!(validate(&table.bytes(), LIMITS).is_err());
    let mut gate_type = Wasi::good();
    gate_type
        .imports
        .push(("lazyos".into(), "syscall".into(), 0, vec![0]));
    assert!(validate(&gate_type.bytes(), LIMITS).is_err());
}

#[test]
fn the_memory_is_imported_shared() {
    for rest in [
        vec![0x01, 17, 0x80, 0x80, 0x01], // unshared
        vec![0x02, 17],                   // shared, no maximum
        vec![0x07, 17, 0x80, 0x80, 0x01], // 64-bit
        vec![0x03, 3, 2],                 // minimum above maximum
        vec![0x03, 1, 0x81, 0x80, 0x01],  // a maximum past the cap
    ] {
        let mut parts = Wasi::good();
        parts.imports[0].3 = rest.clone();
        assert!(validate(&parts.bytes(), LIMITS).is_err(), "{rest:?}");
    }
    let mut elsewhere = Wasi::good();
    elsewhere.imports[0].0 = "mem".into();
    assert!(validate(&elsewhere.bytes(), LIMITS).is_err());
    let mut two = Wasi::good();
    let memory = two.imports[0].clone();
    two.imports.push(memory);
    assert!(validate(&two.bytes(), LIMITS).is_err());
    let mut defines_one = Wasi::good();
    defines_one.memory = Some(vec![1, 0x01, 1, 2]);
    assert_eq!(
        validate(&defines_one.bytes(), LIMITS),
        Err("a WASI program imports its memory and defines none")
    );
    let mut none = Wasi::good();
    none.imports.remove(0);
    assert!(validate(&none.bytes(), LIMITS).is_err());
}

#[test]
fn entry_points_are_checked() {
    let mut on_import = Wasi::good();
    on_import.exports[1].2 = 1;
    assert_eq!(
        validate(&on_import.bytes(), LIMITS),
        Err("an entry point is an import")
    );
    let mut thread_type = Wasi::good();
    thread_type.functions = vec![1, 1];
    assert_eq!(
        validate(&thread_type.bytes(), LIMITS),
        Err("`wasi_thread_start` does not take two i32")
    );
    let mut no_threads = Wasi::good();
    no_threads.exports.pop();
    assert!(validate(&no_threads.bytes(), LIMITS).is_ok());
    let mut no_start = Wasi::good();
    no_start.start = None;
    assert!(validate(&no_start.bytes(), LIMITS).is_ok());
    let mut memory_kind = Wasi::good();
    memory_kind.exports[0].1 = 0;
    assert!(validate(&memory_kind.bytes(), LIMITS).is_err());
}

#[test]
fn hostile_wasi_bytes_soak() {
    let good = Wasi::good().bytes();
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
    assert!(accepted >= good.len(), "{accepted}");
    let mut state = 0x2545_f491_4f6c_dd1du64;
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
