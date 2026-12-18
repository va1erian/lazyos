//! Program modules the WebAssembly suite runs (stage WA2b), assembled
//! here: each imports only `lazyos.syscall`, exports `_start` and a memory
//! of 17 pages growing to 16384, as `user/build.rs` links real programs.

use alloc::vec::Vec;

/// Native syscall numbers the modules call (`syscalls.abi`).
pub const EXIT: u64 = 0;
pub const SBRK: u64 = 4;
pub const CLOCK: u64 = 8;

/// `value` as unsigned LEB128.
fn uleb(mut value: u64, out: &mut Vec<u8>) {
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

/// `value` as signed LEB128.
fn sleb(mut value: i64, out: &mut Vec<u8>) {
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

/// Section `id` holding `body`.
fn section(id: u8, body: &[u8], out: &mut Vec<u8>) {
    out.push(id);
    uleb(body.len() as u64, out);
    out.extend_from_slice(body);
}

/// A name: its length, then its bytes.
fn name(text: &str, out: &mut Vec<u8>) {
    uleb(text.len() as u64, out);
    out.extend_from_slice(text.as_bytes());
}

/// `syscall(nr, a1, 0, 0, 0, 0, 0)`, its result dropped.
fn call(nr: u64, a1: i64, out: &mut Vec<u8>) {
    out.push(0x42);
    sleb(nr as i64, out);
    out.push(0x42);
    sleb(a1, out);
    for _ in 0..5 {
        out.extend_from_slice(&[0x42, 0x00]);
    }
    out.extend_from_slice(&[0x10, 0x00, 0x1a]); // call 0, drop
}

/// A module whose functions after the import have the types `functions`
/// (indices into: 0 the gate, 1 `() -> ()`, 2 `(i32) -> ()`) and the
/// bodies `bodies` (code, without locals or `end`); `_start` is the first.
fn module(functions: &[u8], bodies: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    let mut types = alloc::vec![3, 0x60, 7];
    types.extend_from_slice(&[0x7e; 7]);
    types.extend_from_slice(&[1, 0x7e, 0x60, 0, 0, 0x60, 1, 0x7f, 0]);
    section(1, &types, &mut out);
    let mut imports = alloc::vec![1];
    name("lazyos", &mut imports);
    name("syscall", &mut imports);
    imports.extend_from_slice(&[0, 0]);
    section(2, &imports, &mut out);
    let mut funcs = Vec::new();
    uleb(functions.len() as u64, &mut funcs);
    funcs.extend_from_slice(functions);
    section(3, &funcs, &mut out);
    section(5, &[1, 1, 17, 0x80, 0x80, 0x01], &mut out);
    let mut exports = alloc::vec![2];
    name("memory", &mut exports);
    exports.extend_from_slice(&[2, 0]);
    name("_start", &mut exports);
    exports.extend_from_slice(&[0, 1]);
    section(7, &exports, &mut out);
    let mut code = Vec::new();
    uleb(bodies.len() as u64, &mut code);
    for body in bodies {
        let mut whole = alloc::vec![0]; // no locals
        whole.extend_from_slice(body);
        whole.push(0x0b);
        uleb(whole.len() as u64, &mut code);
        code.extend_from_slice(&whole);
    }
    section(10, &code, &mut out);
    out
}

/// `_start` makes the calls `(nr, a1)` in order, then returns.
pub fn calls(list: &[(u64, i64)]) -> Vec<u8> {
    let mut body = Vec::new();
    for &(nr, a1) in list {
        call(nr, a1, &mut body);
    }
    module(&[1], &[body])
}

/// `_start` recurses `depth` frames deep, then calls `CLOCK` there and
/// returns all the way up.
pub fn deep_call(depth: u32) -> Vec<u8> {
    let mut start = alloc::vec![0x41];
    sleb(i64::from(depth), &mut start);
    start.extend_from_slice(&[0x10, 0x02]); // call $down
                                            // $down(n): if n { $down(n - 1) } else { syscall(CLOCK) }
    let mut down =
        alloc::vec![0x20, 0x00, 0x04, 0x40, 0x20, 0x00, 0x41, 0x01, 0x6b, 0x10, 0x02, 0x05];
    call(CLOCK, 0, &mut down);
    down.push(0x0b); // end if
    module(&[1, 2], &[start, down])
}
