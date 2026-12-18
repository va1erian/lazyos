//! The wait routing (stage WA4b) on a hand-built module that has every
//! place a function index lives, and hostile bytes.

use crate::code::put_u32;
use crate::waits::{route, NOTIFY, WAIT32, WAIT64};
use std::vec;
use std::vec::Vec;

fn name(text: &str, out: &mut Vec<u8>) {
    put_u32(text.len() as u32, out);
    out.extend_from_slice(text.as_bytes());
}

fn section(id: u8, body: &[u8], out: &mut Vec<u8>) {
    out.push(id);
    put_u32(body.len() as u32, out);
    out.extend_from_slice(body);
}

fn body(code: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    put_u32(code.len() as u32 + 1, &mut out);
    out.push(0); // no locals
    out.extend_from_slice(code);
    out
}

const NOP: fn() = || {};

/// `_start` (function 1): a wait32 at offset 0, a notify at offset 8, a
/// call of function 2, a wait64 at offset 16 and a `ref.func 2`.
/// Function 2: a call of the import (0) and the same wait32 as `_start`.
fn start_code(f2: u8, wait32: Option<u8>, notify: Option<u8>, wait64: Option<u8>) -> Vec<u8> {
    let mut code = vec![0x41, 0, 0x41, 0, 0x42, 0x7f];
    match wait32 {
        Some(helper) => code.extend([0x10, helper]),
        None => code.extend([0xfe, 0x01, 2, 0]),
    }
    code.extend([0x1a, 0x41, 4, 0x41, 1]);
    match notify {
        Some(helper) => code.extend([0x10, helper]),
        None => code.extend([0xfe, 0x00, 2, 8]),
    }
    code.extend([0x1a, 0x10, f2, 0x41, 0, 0x42, 0, 0x42, 0]);
    match wait64 {
        Some(helper) => code.extend([0x10, helper]),
        None => code.extend([0xfe, 0x02, 3, 16]),
    }
    code.extend([0x1a, 0xd2, f2, 0x1a, 0x0b]);
    code
}

fn second_code(wait32: Option<u8>) -> Vec<u8> {
    let mut code = vec![0x10, 0, 0x1a, 0x41, 0, 0x41, 0, 0x42, 0];
    match wait32 {
        Some(helper) => code.extend([0x10, helper]),
        None => code.extend([0xfe, 0x01, 2, 0]),
    }
    code.extend([0x1a, 0x0b]);
    code
}

/// The module, with the code given (original or as routed) and its
/// function indices: `_start`, function 2 and their types section.
fn module(routed: bool) -> Vec<u8> {
    let (f1, f2) = if routed { (4, 5) } else { (1, 2) };
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    let mut types = vec![if routed { 8 } else { 2 }];
    types.extend([0x60, 0, 0, 0x60, 0, 1, 0x7f]);
    if routed {
        for address in [0x7e, 0x7f] {
            types.extend([0x60, 3, address, 0x7f, 0x7e, 1, 0x7f]);
            types.extend([0x60, 3, address, 0x7e, 0x7e, 1, 0x7f]);
            types.extend([0x60, 2, address, 0x7f, 1, 0x7f]);
        }
    }
    section(1, &types, &mut out);
    let mut imports = vec![if routed { 5 } else { 2 }];
    name("env", &mut imports);
    name("memory", &mut imports);
    imports.extend([0x02, 0x03, 1, 2]);
    name("wasi_snapshot_preview1", &mut imports);
    name("sched_yield", &mut imports);
    imports.extend([0, 1]);
    if routed {
        for (at, field) in [WAIT32, WAIT64, NOTIFY].iter().enumerate() {
            name("lazyos", &mut imports);
            name(field, &mut imports);
            imports.extend([0, 2 + at as u8]);
        }
    }
    section(2, &imports, &mut out);
    // Helpers, sorted by kind then offset: notify (type 7), wait32 (5),
    // wait64 (6).
    let functions: &[u8] = if routed {
        &[5, 0, 0, 7, 5, 6]
    } else {
        &[2, 0, 0]
    };
    section(3, functions, &mut out);
    section(4, &[1, 0x70, 0, 1], &mut out);
    section(6, &[1, 0x70, 0, 0xd2, f2, 0x0b], &mut out);
    let mut exports = vec![1];
    name("_start", &mut exports);
    exports.extend([0, f1]);
    section(7, &exports, &mut out);
    section(8, &[f2], &mut out);
    // An active segment of table 0 and a declarative one.
    section(9, &[2, 0, 0x41, 0, 0x0b, 1, f2, 3, 0, 1, f2], &mut out);
    let mut code = vec![if routed { 5 } else { 2 }];
    let helper = |n: u8| routed.then_some(6 + n);
    code.extend(body(&start_code(f2, helper(1), helper(0), helper(2))));
    code.extend(body(&second_code(helper(1))));
    if routed {
        for helper in helpers() {
            put_u32(helper.len() as u32, &mut code);
            code.extend(helper);
        }
    }
    section(10, &code, &mut out);
    let mut custom = Vec::new();
    name("producers", &mut custom);
    custom.push(0);
    section(0, &custom, &mut out);
    out
}

/// The helpers the routed module ends with: notify at offset 8 (import
/// 3), wait32 at 0 (import 1, no add), wait64 at 16 (import 2); each
/// traps on a negative answer.
fn helpers() -> [Vec<u8>; 3] {
    let tail = |answer: u8| {
        [
            0x22, answer, 0x41, 0, 0x48, 0x04, 0x40, 0x00, 0x0b, 0x20, answer, 0x0b,
        ]
    };
    let mut notify = vec![1, 1, 0x7f, 0x20, 0, 0xad, 0x42, 8, 0x7c, 0x20, 1, 0x10, 3];
    notify.extend(tail(2));
    let mut wait32 = vec![1, 1, 0x7f, 0x20, 0, 0xad, 0x20, 1, 0x20, 2, 0x10, 1];
    wait32.extend(tail(3));
    let mut wait64 = vec![
        1, 1, 0x7f, 0x20, 0, 0xad, 0x42, 16, 0x7c, 0x20, 1, 0x20, 2, 0x10, 2,
    ];
    wait64.extend(tail(3));
    [notify, wait32, wait64]
}

#[test]
fn every_index_moves_and_every_site_is_routed() {
    let mut original = module(false);
    // A `name` section, which the routing drops.
    let mut names = Vec::new();
    name("name", &mut names);
    names.extend([1, 2, 1, 1, 1, b'f']);
    section(0, &names, &mut original);
    let routed = route(&original, NOP).expect("routes").expect("has waits");
    assert_eq!((routed.sites, routed.helpers), (4, 3));
    assert_eq!(routed.bytes, module(true));
    // Routing the routed module finds nothing left.
    assert!(route(&routed.bytes, NOP).expect("parses").is_none());
}

#[test]
fn a_module_without_waits_is_left_alone() {
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    section(1, &[1, 0x60, 0, 0], &mut module);
    section(3, &[1, 0], &mut module);
    // No locals, `atomic.fence`, `end`: atomics, but no wait.
    section(10, &[1, 5, 0, 0xfe, 0x03, 0, 0x0b], &mut module);
    assert!(route(&module, NOP).expect("parses").is_none());
}

#[test]
fn unknown_instructions_and_misaligned_waits_are_refused() {
    for code in [
        vec![0x06, 0x40, 0x0b, 0x0b],       // `try`: exception handling
        vec![0xfb, 0x00, 0x0b],             // GC prefix
        vec![0x14, 0x00, 0x0b],             // `call_ref`
        vec![0xfe, 0x01, 1, 0, 0x1a, 0x0b], // wait32, alignment 1
        vec![0xfe, 0x7f, 0x0b],             // an unknown atomic
        vec![0xfc, 0x20, 0x0b],             // an unknown bulk op
    ] {
        let mut module = b"\0asm\x01\0\0\0".to_vec();
        section(1, &[1, 0x60, 0, 0], &mut module);
        section(3, &[1, 0], &mut module);
        let mut bodies = vec![1];
        bodies.extend(body(&code));
        section(10, &bodies, &mut module);
        assert!(route(&module, NOP).is_err(), "{code:x?}");
    }
}

#[test]
fn truncated_and_flipped_modules_never_panic() {
    let original = module(false);
    for len in 0..original.len() {
        let _ = route(&original[..len], NOP);
    }
    for at in 8..original.len() {
        for bit in 0..8 {
            let mut flipped = original.clone();
            flipped[at] ^= 1 << bit;
            let _ = route(&flipped, NOP);
        }
    }
}

#[test]
fn the_pace_is_called_on_long_bodies() {
    use core::sync::atomic::{AtomicU32, Ordering};
    static PACED: AtomicU32 = AtomicU32::new(0);
    let mut code = vec![0x01; 20_000];
    code.extend([0x41, 0, 0x41, 0, 0xfe, 0x00, 2, 0, 0x1a, 0x0b]);
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    section(1, &[1, 0x60, 0, 0], &mut module);
    section(3, &[1, 0], &mut module);
    let mut bodies = vec![1];
    bodies.extend(body(&code));
    section(10, &bodies, &mut module);
    let routed = route(&module, || {
        PACED.fetch_add(1, Ordering::Relaxed);
    })
    .expect("routes")
    .expect("has a notify");
    assert_eq!(routed.sites, 1);
    // Two passes over 20,006 instructions: four paces at least.
    assert!(PACED.load(Ordering::Relaxed) >= 4);
}
