//! WASI program modules the WebAssembly suite runs (stage WA4a),
//! assembled here as `wasm32-wasip1-threads` links one: a shared memory
//! imported as `env.memory`, the preview 1 functions a case names, `_start`
//! and the memory exported. `_start` runs a script of steps; the first
//! step whose result is not the one expected ends the program with
//! `proc_exit(step << 8 | result & 0xff)`, so a status of 0 means every
//! step held.

use alloc::vec::Vec;

use super::wasm_modules::{sleb, uleb};

/// One parameter of a call.
#[derive(Clone, Copy)]
pub enum Arg {
    I32(i32),
    I64(i64),
}

/// One step of `_start`.
pub enum Step {
    /// Call the import named, expecting its `i32` result.
    Call(&'static str, Vec<Arg>, i32),
    /// The `i32` at an address of memory must be this.
    Load(u32, i32),
    /// End with `proc_exit(code)` (the import must be listed).
    Exit(i32),
    /// `unreachable`: the program traps.
    Trap,
}

/// The parameter types of import `name` (`wasiabi`'s table).
fn params(name: &str) -> Vec<u8> {
    match wasiabi::FUNCS.iter().find(|func| func.name == name) {
        Some(func) => func.params.iter().map(|val| val.code()).collect(),
        None => panic!("no WASI function {name}"),
    }
}

/// The module that imports `imports` (preview 1 names, or
/// `thread-spawn`), holds `data` at its addresses and runs `steps`.
pub fn module(imports: &[&'static str], data: &[(u32, &[u8])], steps: &[Step]) -> Vec<u8> {
    // Shared, 17 pages growing to 32: small, as a test's should be.
    module_pages((17, 32), imports, data, steps)
}

/// [`module`] with a memory of `pages` (initial, maximum).
pub fn module_pages(
    pages: (u32, u32),
    imports: &[&'static str],
    data: &[(u32, &[u8])],
    steps: &[Step],
) -> Vec<u8> {
    build(pages, imports, data, steps, None)
}

/// [`module`] whose `_start` first recurses `depth` frames deep
/// (`$down(n)`: `n` ? `$down(n - 1)` : the steps), so the steps' calls are
/// made with that much of the engine's stack used.
pub fn deep_module(
    depth: u32,
    imports: &[&'static str],
    data: &[(u32, &[u8])],
    steps: &[Step],
) -> Vec<u8> {
    build((17, 32), imports, data, steps, Some(depth))
}

/// The module: `_start` is the steps, or with `depth` a call down to them.
fn build(
    pages: (u32, u32),
    imports: &[&'static str],
    data: &[(u32, &[u8])],
    steps: &[Step],
    depth: Option<u32>,
) -> Vec<u8> {
    let n = imports.len() as u64;
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    // Types: one per import, then `_start`'s `() -> ()`.
    let mut types = Vec::new();
    uleb(n + 1 + u64::from(depth.is_some()), &mut types);
    for name in imports {
        let ps = params(name);
        types.push(0x60);
        uleb(ps.len() as u64, &mut types);
        types.extend_from_slice(&ps);
        let returns = *name != "proc_exit";
        types.extend_from_slice(if returns { &[1, 0x7f] } else { &[0] });
    }
    types.extend_from_slice(&[0x60, 0, 0]);
    if depth.is_some() {
        // `$down`'s `(i32) -> ()`, one more type.
        types.extend_from_slice(&[0x60, 1, 0x7f, 0]);
    }
    section(1, &types, &mut out);
    let mut section2 = Vec::new();
    uleb(imports.len() as u64 + 1, &mut section2);
    text("env", &mut section2);
    text("memory", &mut section2);
    section2.extend_from_slice(&[0x02, 0x03]);
    uleb(u64::from(pages.0), &mut section2);
    uleb(u64::from(pages.1), &mut section2);
    for (index, name) in imports.iter().enumerate() {
        let module = if *name == "thread-spawn" {
            "wasi"
        } else {
            "wasi_snapshot_preview1"
        };
        text(module, &mut section2);
        text(name, &mut section2);
        section2.push(0x00);
        uleb(index as u64, &mut section2);
    }
    section(2, &section2, &mut out);
    // `_start` (type n), then with a depth `$down` (n + 1) and the steps'
    // function (n).
    let mut funcs = Vec::new();
    if depth.is_some() {
        funcs.push(3);
        for kind in [n, n + 1, n] {
            uleb(kind, &mut funcs);
        }
    } else {
        uleb(1, &mut funcs);
        uleb(n, &mut funcs);
    }
    section(3, &funcs, &mut out);
    let mut exports = alloc::vec![2];
    text("memory", &mut exports);
    exports.extend_from_slice(&[0x02, 0x00]);
    text("_start", &mut exports);
    exports.push(0x00);
    uleb(imports.len() as u64, &mut exports);
    section(7, &exports, &mut out);
    let mut body = alloc::vec![0x01, 0x01, 0x7f]; // one i32 local: the result
    for (index, step) in steps.iter().enumerate() {
        emit(imports, index as i32 + 1, step, &mut body);
    }
    body.push(0x0b);
    let mut bodies = Vec::new();
    if let Some(depth) = depth {
        let mut start = alloc::vec![0x00, 0x41]; // no locals, i32.const
        sleb(i64::from(depth), &mut start);
        start.push(0x10);
        uleb(n + 1, &mut start);
        start.push(0x0b);
        // local.get 0, if, local.get 0, 1, sub, call $down, else, call
        // the steps, end.
        let mut down =
            alloc::vec![0x00, 0x20, 0x00, 0x04, 0x40, 0x20, 0x00, 0x41, 0x01, 0x6b, 0x10];
        uleb(n + 1, &mut down);
        down.extend_from_slice(&[0x05, 0x10]);
        uleb(n + 2, &mut down);
        down.extend_from_slice(&[0x0b, 0x0b]);
        bodies.extend([start, down]);
    }
    bodies.push(body);
    let mut code = Vec::new();
    uleb(bodies.len() as u64, &mut code);
    for body in &bodies {
        uleb(body.len() as u64, &mut code);
        code.extend_from_slice(body);
    }
    section(10, &code, &mut out);
    let mut segments = Vec::new();
    uleb(data.len() as u64, &mut segments);
    for (at, bytes) in data {
        segments.push(0x00); // active, memory 0
        segments.push(0x41);
        sleb(i64::from(*at), &mut segments);
        segments.push(0x0b);
        uleb(bytes.len() as u64, &mut segments);
        segments.extend_from_slice(bytes);
    }
    section(11, &segments, &mut out);
    out
}

/// The function index of import `name`.
fn index_of(imports: &[&str], name: &str) -> u64 {
    match imports.iter().position(|import| *import == name) {
        Some(index) => index as u64,
        None => panic!("{name} is not imported"),
    }
}

/// One step: on a mismatch, `proc_exit(number)` (or `unreachable` when
/// `proc_exit` is not imported).
fn emit(imports: &[&str], number: i32, step: &Step, out: &mut Vec<u8>) {
    match step {
        Step::Call(name, args, expect) => {
            for arg in args {
                match arg {
                    Arg::I32(value) => {
                        out.push(0x41);
                        sleb(i64::from(*value), out);
                    }
                    Arg::I64(value) => {
                        out.push(0x42);
                        sleb(*value, out);
                    }
                }
            }
            out.push(0x10);
            uleb(index_of(imports, name), out);
            out.extend_from_slice(&[0x22, 0x00]); // local.tee 0
            out.push(0x41);
            sleb(i64::from(*expect), out);
        }
        Step::Load(at, expect) => {
            out.push(0x41);
            sleb(i64::from(*at), out);
            out.extend_from_slice(&[0x28, 0x02, 0x00]); // i32.load align=4
            out.extend_from_slice(&[0x22, 0x00]); // local.tee 0
            out.push(0x41);
            sleb(i64::from(*expect), out);
        }
        Step::Exit(code) => {
            out.push(0x41);
            sleb(i64::from(*code), out);
            out.push(0x10);
            uleb(index_of(imports, "proc_exit"), out);
            return;
        }
        Step::Trap => {
            out.push(0x00);
            return;
        }
    }
    // i32.ne, if: fail with this step's number and the low byte of what
    // it got.
    out.extend_from_slice(&[0x47, 0x04, 0x40]);
    if imports.contains(&"proc_exit") {
        out.push(0x41);
        sleb(i64::from(number << 8), out);
        out.extend_from_slice(&[0x20, 0x00, 0x41]); // local.get 0, i32.const
        sleb(0xff, out);
        out.extend_from_slice(&[0x71, 0x72]); // i32.and, i32.or
        out.push(0x10);
        uleb(index_of(imports, "proc_exit"), out);
    } else {
        out.push(0x00);
    }
    out.push(0x0b);
}

fn section(id: u8, body: &[u8], out: &mut Vec<u8>) {
    out.push(id);
    uleb(body.len() as u64, out);
    out.extend_from_slice(body);
}

fn text(value: &str, out: &mut Vec<u8>) {
    uleb(value.len() as u64, out);
    out.extend_from_slice(value.as_bytes());
}
