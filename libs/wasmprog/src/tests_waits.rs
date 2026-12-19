//! The wait routing (stage WA4b) on a hand-built module that has every
//! place a function index lives, and hostile bytes.

use crate::code::put_u32;
use crate::waits::{route, GROW, NOTIFY, WAIT32, WAIT64};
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

/// Route with every allocation admitted.
fn route_all(bytes: &[u8], pace: fn()) -> Result<Option<crate::waits::Routed>, &'static str> {
    route(bytes, pace, |_| true)
}

/// `_start` (function 1): a wait32 at offset 0, a notify at offset 8, a
/// call of function 2, a wait64 at offset 16 and a `ref.func 2`.
/// Function 2: a call of the import (0) and the same wait32 as `_start`.
fn start_code(f2: u8, wait32: Option<u8>, notify: Option<u8>, wait64: Option<u8>) -> Vec<u8> {
    let mut code = vec![0x41, 0, 0x41, 0, 0x42, 0x7f];
    match wait32 {
        Some(helper) => code.extend([0x41, 0, 0x10, helper]),
        None => code.extend([0xfe, 0x01, 2, 0]),
    }
    code.extend([0x1a, 0x41, 4, 0x41, 1]);
    match notify {
        Some(helper) => code.extend([0x41, 8, 0x10, helper]),
        None => code.extend([0xfe, 0x00, 2, 8]),
    }
    code.extend([0x1a, 0x10, f2, 0x41, 0, 0x42, 0, 0x42, 0]);
    match wait64 {
        Some(helper) => code.extend([0x41, 16, 0x10, helper]),
        None => code.extend([0xfe, 0x02, 3, 16]),
    }
    code.extend([0x1a, 0xd2, f2, 0x1a, 0x0b]);
    code
}

/// Function 2 also grows the memory a page: `memory.grow`, or (routed) a
/// call of the kernel's grow, import 4.
fn second_code(wait32: Option<u8>, routed: bool) -> Vec<u8> {
    let mut code = vec![0x10, 0, 0x1a, 0x41, 1];
    code.extend(if routed { [0x10, 4] } else { [0x40, 0] });
    code.extend([0x1a, 0x41, 0, 0x41, 0, 0x42, 0]);
    match wait32 {
        Some(helper) => code.extend([0x41, 0, 0x10, helper]),
        None => code.extend([0xfe, 0x01, 2, 0]),
    }
    code.extend([0x1a, 0x0b]);
    code
}

/// The module, with the code given (original or as routed) and its
/// function indices: `_start`, function 2 and their types section.
fn module(routed: bool) -> Vec<u8> {
    let (f1, f2) = if routed { (5, 6) } else { (1, 2) };
    let mut out = b"\0asm\x01\0\0\0".to_vec();
    let mut types = vec![if routed { 9 } else { 2 }];
    types.extend([0x60, 0, 0, 0x60, 0, 1, 0x7f]);
    if routed {
        types.extend([0x60, 3, 0x7e, 0x7f, 0x7e, 1, 0x7f]);
        types.extend([0x60, 3, 0x7e, 0x7e, 0x7e, 1, 0x7f]);
        types.extend([0x60, 2, 0x7e, 0x7f, 1, 0x7f]);
        types.extend([0x60, 1, 0x7f, 1, 0x7f]);
        types.extend([0x60, 4, 0x7f, 0x7f, 0x7e, 0x7f, 1, 0x7f]);
        types.extend([0x60, 4, 0x7f, 0x7e, 0x7e, 0x7f, 1, 0x7f]);
        types.extend([0x60, 3, 0x7f, 0x7f, 0x7f, 1, 0x7f]);
    }
    section(1, &types, &mut out);
    let mut imports = vec![if routed { 6 } else { 2 }];
    name("env", &mut imports);
    name("memory", &mut imports);
    imports.extend([0x02, 0x03, 1, 2]);
    name("wasi_snapshot_preview1", &mut imports);
    name("sched_yield", &mut imports);
    imports.extend([0, 1]);
    if routed {
        for (at, field) in [WAIT32, WAIT64, NOTIFY, GROW].iter().enumerate() {
            name("lazyos", &mut imports);
            name(field, &mut imports);
            imports.extend([0, 2 + at as u8]);
        }
    }
    section(2, &imports, &mut out);
    // Helpers in order: wait32 (type 6), wait64 (7), notify (8).
    let functions: &[u8] = if routed {
        &[5, 0, 0, 6, 7, 8]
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
    // wait32 is function 7, wait64 8, notify 9.
    let helper = |n: u8| routed.then_some(7 + n);
    code.extend(body(&start_code(f2, helper(0), helper(2), helper(1))));
    code.extend(body(&second_code(helper(0), routed)));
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

/// The helpers the routed module ends with, each adding its last
/// parameter (the offset) to the address and trapping on a negative
/// answer: wait32 (import 1), wait64 (import 2), notify (import 3).
fn helpers() -> [Vec<u8>; 3] {
    let tail = |answer: u8| {
        [
            0x22, answer, 0x41, 0, 0x48, 0x04, 0x40, 0x00, 0x0b, 0x20, answer, 0x0b,
        ]
    };
    let wait = |import: u8| {
        let mut body = vec![1, 1, 0x7f, 0x20, 0, 0xad, 0x20, 3, 0xad, 0x7c];
        body.extend([0x20, 1, 0x20, 2, 0x10, import]);
        body.extend(tail(4));
        body
    };
    let mut notify = vec![
        1, 1, 0x7f, 0x20, 0, 0xad, 0x20, 2, 0xad, 0x7c, 0x20, 1, 0x10, 3,
    ];
    notify.extend(tail(3));
    [wait(1), wait(2), notify]
}

#[test]
fn every_index_moves_and_every_site_is_routed() {
    let mut original = module(false);
    // A `name` section, which the routing drops.
    let mut names = Vec::new();
    name("name", &mut names);
    names.extend([1, 2, 1, 1, 1, b'f']);
    section(0, &names, &mut original);
    let routed = route_all(&original, NOP)
        .expect("routes")
        .expect("has waits");
    assert_eq!((routed.sites, routed.grows, routed.helpers), (4, 1, 3));
    assert_eq!(routed.bytes, module(true));
    // Routing the routed module finds nothing left.
    assert!(route_all(&routed.bytes, NOP).expect("parses").is_none());
}

#[test]
fn a_module_without_waits_is_left_alone() {
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    section(1, &[1, 0x60, 0, 0], &mut module);
    section(3, &[1, 0], &mut module);
    // No locals, `atomic.fence`, `end`: atomics, but no wait.
    section(10, &[1, 5, 0, 0xfe, 0x03, 0, 0x0b], &mut module);
    assert!(route_all(&module, NOP).expect("parses").is_none());
}

/// A module importing its memory whose one function grows it a page:
/// `memory.grow` with memory index `memory`.
fn grow_module(memory: u8) -> Vec<u8> {
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    section(1, &[1, 0x60, 0, 0], &mut module);
    let mut imports = vec![1];
    name("env", &mut imports);
    name("memory", &mut imports);
    imports.extend([0x02, 0x03, 1, 2]);
    section(2, &imports, &mut module);
    section(3, &[1, 0], &mut module);
    // No locals; `memory.grow` of a page, dropped; `end`.
    section(
        10,
        &[1, 7, 0, 0x41, 1, 0x40, memory, 0x1a, 0x0b],
        &mut module,
    );
    module
}

#[test]
fn a_module_that_only_grows_is_routed() {
    let routed = route_all(&grow_module(0), NOP)
        .expect("routes")
        .expect("has a grow");
    assert_eq!((routed.sites, routed.grows), (0, 1));
    // The grow is a call of the fourth added import (the memory is no
    // function import), the imports four more, the types seven more.
    let call = [0x41, 1, 0x10, 3, 0x1a, 0x0b];
    assert!(routed.bytes.windows(call.len()).any(|w| w == call));
    let grow = [6, b'l', b'a', b'z', b'y', b'o', b's', 11];
    assert!(routed.bytes.windows(grow.len()).any(|w| w == grow));
    // No grow is left behind: routing the routed module finds nothing.
    assert!(route_all(&routed.bytes, NOP).expect("parses").is_none());
    // A grow of another memory is refused.
    assert!(route_all(&grow_module(1), NOP).is_err());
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
        assert!(route_all(&module, NOP).is_err(), "{code:x?}");
    }
}

#[test]
fn truncated_and_flipped_modules_never_panic() {
    let original = module(false);
    for len in 0..original.len() {
        let _ = route_all(&original[..len], NOP);
    }
    for at in 8..original.len() {
        for bit in 0..8 {
            let mut flipped = original.clone();
            flipped[at] ^= 1 << bit;
            let _ = route_all(&flipped, NOP);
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
    let routed = route_all(&module, || {
        PACED.fetch_add(1, Ordering::Relaxed);
    })
    .expect("routes")
    .expect("has a notify");
    assert_eq!(routed.sites, 1);
    // Two passes over 20,006 instructions: four paces at least.
    assert!(PACED.load(Ordering::Relaxed) >= 4);
}

/// A module of one function whose body is `code` (no locals), with a
/// notify so that it is routed.
fn one_body(code: &[u8]) -> Vec<u8> {
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    section(1, &[1, 0x60, 0, 0], &mut module);
    section(3, &[1, 0], &mut module);
    let mut whole = vec![0x41, 0, 0x41, 0, 0xfe, 0x00, 2, 0, 0x1a];
    whole.extend_from_slice(code);
    let mut bodies = vec![1];
    bodies.extend(body(&whole));
    section(10, &bodies, &mut module);
    module
}

#[test]
fn an_index_the_module_does_not_have_is_refused() {
    for code in [
        vec![0x10, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x0b], // call 0xffffffff
        vec![0x10, 0xfd, 0xff, 0xff, 0xff, 0x0f, 0x0b], // call u32::MAX - 2
        vec![0x10, 1, 0x0b],                            // one past the last
        vec![0xd2, 1, 0x1a, 0x0b],                      // ref.func past it
        vec![0x41, 0, 0x11, 1, 0, 0x0b],                // call_indirect type 1
        vec![0x02, 1, 0x0b, 0x0b],                      // a block of type 1
    ] {
        assert!(route_all(&one_body(&code), NOP).is_err(), "{code:x?}");
    }
    // The module's own function and type are fine.
    assert!(route_all(&one_body(&[0x10, 0, 0x02, 0, 0x0b, 0x0b]), NOP).is_ok());
}

#[test]
fn the_rewrite_asks_for_its_memory_and_stays_in_its_bound() {
    // Many sites at many offsets: the helpers stay three, the module
    // grows by at most 8 bytes a site.
    let mut code = Vec::new();
    for offset in (0u32..3000).rev() {
        code.extend([0x41, 0, 0x41, 0, 0xfe, 0x00, 2]);
        put_u32(offset * 4, &mut code);
        code.push(0x1a);
    }
    code.push(0x0b);
    let module = one_body(&code);
    let mut asked = 0;
    let routed = route(&module, NOP, |bytes| {
        asked = bytes;
        true
    })
    .expect("routes")
    .expect("has waits");
    assert_eq!((routed.sites, routed.helpers), (3001, 3));
    assert!(routed.bytes.len() <= module.len() + 8 * 3001 + 512);
    assert!(asked >= routed.bytes.len());
    assert!(route(&module, NOP, |_| false).is_err());
}

/// A module of `functions` functions (the first with a notify, the rest
/// empty) whose element segment holds `entries` times function 125: every
/// entry's index takes one byte more once moved.
fn many_elements(functions: u32, entries: u32) -> Vec<u8> {
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    section(1, &[1, 0x60, 0, 0], &mut module);
    let mut types = Vec::new();
    put_u32(functions, &mut types);
    types.extend(core::iter::repeat_n(0, functions as usize));
    section(3, &types, &mut module);
    let mut element = vec![1, 0, 0x41, 0, 0x0b];
    put_u32(entries, &mut element);
    element.extend(core::iter::repeat_n(125, entries as usize));
    section(9, &element, &mut module);
    let mut bodies = Vec::new();
    put_u32(functions, &mut bodies);
    bodies.extend(body(&[0x41, 0, 0x41, 0, 0xfe, 0x00, 2, 0, 0x1a, 0x0b]));
    for _ in 1..functions {
        bodies.extend(body(&[0x0b]));
    }
    section(10, &bodies, &mut module);
    module
}

#[test]
fn moved_indices_stay_in_the_bound_asked_for() {
    let module = many_elements(130, 50_000);
    let mut asked = Vec::new();
    let routed = route(&module, NOP, |bytes| {
        asked.push(bytes);
        true
    })
    .expect("routes")
    .expect("has a notify");
    // Asked before counting (twice the code section), then for the output.
    assert_eq!(asked.len(), 2);
    assert!(asked[0] < module.len());
    // Every entry grew by a byte: the output is near twice the module,
    // and its buffer was never grown past what was asked.
    assert!(routed.bytes.len() > module.len() + 49_000);
    assert!(routed.bytes.capacity() <= asked[1]);
    // Refused before counting: nothing is read.
    assert_eq!(
        route(&module, NOP, |_| false).unwrap_err(),
        crate::waits::NO_MEMORY
    );
}

#[test]
fn many_custom_sections_are_paced() {
    use core::sync::atomic::{AtomicU32, Ordering};
    static PACED: AtomicU32 = AtomicU32::new(0);
    let mut module = one_body(&[0x0b]);
    for _ in 0..50_000 {
        module.extend([0, 1, 0]);
    }
    let routed = route_all(&module, || {
        PACED.fetch_add(1, Ordering::Relaxed);
    })
    .expect("routes")
    .expect("has a notify");
    assert!(routed.bytes.len() > 150_000);
    // Two scans of 50,000 sections at least: twelve paces.
    assert!(PACED.load(Ordering::Relaxed) >= 12);
}

#[test]
fn exports_and_typed_selects_are_paced_or_refused() {
    use core::sync::atomic::{AtomicU32, Ordering};
    static PACED: AtomicU32 = AtomicU32::new(0);
    let mut module = one_body(&[0x0b]);
    let mut exports = Vec::new();
    put_u32(100_000, &mut exports);
    for _ in 0..100_000 {
        exports.extend([0, 0, 0]);
    }
    section(7, &exports, &mut module);
    route_all(&module, || {
        PACED.fetch_add(1, Ordering::Relaxed);
    })
    .expect("routes")
    .expect("has a notify");
    assert!(PACED.load(Ordering::Relaxed) >= 12);
    // A typed select of anything but one type is not WebAssembly.
    let two = one_body(&[0x41, 0, 0x41, 0, 0x41, 0, 0x1c, 2, 0x7f, 0x7f, 0x1a, 0x0b]);
    assert!(route_all(&two, NOP).is_err());
    let one = one_body(&[0x41, 0, 0x41, 0, 0x41, 0, 0x1c, 1, 0x7f, 0x1a, 0x0b]);
    assert!(route_all(&one, NOP).is_ok());
}

#[test]
fn empty_bodies_are_paced() {
    use core::sync::atomic::{AtomicU32, Ordering};
    static PACED: AtomicU32 = AtomicU32::new(0);
    const BODIES: u32 = 100_000;
    let mut module = b"\0asm\x01\0\0\0".to_vec();
    section(1, &[1, 0x60, 0, 0], &mut module);
    let mut functions = Vec::new();
    put_u32(BODIES, &mut functions);
    functions.extend(core::iter::repeat_n(0, BODIES as usize));
    section(3, &functions, &mut module);
    // Bodies of no instruction at all: `01 00`.
    let mut bodies = Vec::new();
    put_u32(BODIES, &mut bodies);
    for _ in 0..BODIES {
        bodies.extend([1, 0]);
    }
    section(10, &bodies, &mut module);
    let routed = route_all(&module, || {
        PACED.fetch_add(1, Ordering::Relaxed);
    })
    .expect("parses");
    assert!(routed.is_none());
    assert!(PACED.load(Ordering::Relaxed) >= 12);
}

#[test]
fn unassigned_simd_and_other_memories_are_refused() {
    let simd = |sub: u8| {
        let mut code = vec![0x41, 0, 0xfd];
        put_u32(u32::from(sub), &mut code);
        code.extend([0x1a, 0x0b]);
        code
    };
    // A gap in the fixed-width opcodes, and an assigned neighbour
    // (`i32x4.all_true` after the gap at 0xa2) on a v128.
    assert!(route_all(&one_body(&simd(0xa2)), NOP).is_err());
    let all_true = [0xfd, 0x0c]
        .iter()
        .copied()
        .chain([0; 16])
        .chain([0xfd, 0xa3, 0x01, 0x1a, 0x0b]);
    assert!(route_all(&one_body(&all_true.collect::<Vec<_>>()), NOP).is_ok());
    // `memory.fill`, `memory.copy` and `memory.init` of memory 1.
    for code in [
        vec![0x41, 0, 0x41, 0, 0x41, 0, 0xfc, 11, 1, 0x0b],
        vec![0x41, 0, 0x41, 0, 0x41, 0, 0xfc, 10, 0, 1, 0x0b],
        vec![0x41, 0, 0x41, 0, 0x41, 0, 0xfc, 8, 0, 1, 0x0b],
    ] {
        assert!(route_all(&one_body(&code), NOP).is_err(), "{code:x?}");
    }
    let fill = [0x41, 0, 0x41, 0, 0x41, 0, 0xfc, 11, 0, 0x0b];
    assert!(route_all(&one_body(&fill), NOP).is_ok());
}
