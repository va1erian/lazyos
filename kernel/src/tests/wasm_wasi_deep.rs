//! A WASI program's calls at the edge of the engine's stack (stage WA4a):
//! as `wasm_program_deep_call_soak` does for a native program, a coarse
//! sweep finds the depth where the stack runs out, then a fine one walks
//! the last stretch below it, so some run makes its calls with almost no
//! stack left. The calls are the WASI table's heavier ones: `path_open`
//! (a walk from a preopen, a descriptor made) and a `random_get` of
//! 64 KiB (a copy out through the gate's chunks). Each run returns or
//! traps as the program's own fault, none stops the kernel inside a call,
//! and no preopen record is left behind.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::wasm_common::TRAPPED;
use super::wasm_wasi::{call, open, parent, run, with_tmp, ARGS, ENV};
use super::wasm_wasi_modules::{deep_module, Arg::I32};
use super::*;
use wasiabi::errno as e;

pub const CASES: &[(&str, Test)] = &[("wasm_wasi_deep_call_soak", deep_call_soak)];

/// `"."`, the path `path_open` walks from the preopen.
const DOT: u32 = 1024;
/// Where `random_get` writes, and how much: 64 KiB.
const RANDOM_AT: u32 = 4096;
const RANDOM_LEN: i32 = 65536;

/// The program recursing `depth` frames, then opening `.` under its
/// preopen (fd 3), closing it, and filling 64 KiB with `random_get`.
fn deep(depth: u32) -> Vec<u8> {
    let dir = i32::from(wasiabi::oflags::DIRECTORY);
    let read = wasiabi::rights::FD_READ as i64;
    deep_module(
        depth,
        &["path_open", "fd_close", "random_get", "proc_exit"],
        &[(DOT, b".")],
        &[
            open(3, (DOT as i32, 1), dir, read, e::SUCCESS),
            call("fd_close", &[I32(4)], e::SUCCESS),
            call(
                "random_get",
                &[I32(RANDOM_AT as i32), I32(RANDOM_LEN)],
                e::SUCCESS,
            ),
        ],
    )
}

/// Run the program at `depth`: whether it returned (false: it trapped).
fn returned(depth: u32) -> Result<bool, String> {
    match run(&deep(depth), &ARGS, &ENV, b"/tmp\0")? {
        0 => Ok(true),
        TRAPPED => Ok(false),
        other => Err(format!("depth {depth}: status {other:#x}")),
    }
}

fn records() -> (usize, usize) {
    (
        crate::process::preopens::live_count(),
        crate::process::linux::wasi::preopens_open(),
    )
}

fn deep_call_soak() -> Result<(), String> {
    const COARSE: u32 = 1_000;
    const FINE: u32 = 4;
    const MAX: u32 = 600_000;
    parent();
    with_tmp(|| {
        let before = records();
        let mut limit = COARSE;
        while returned(limit)? {
            limit += COARSE;
            check!(limit <= MAX, "the sweep never reached the stack's limit");
        }
        check!(
            limit > COARSE,
            "the stack ran out within the first {COARSE} frames: no sweep below it"
        );
        let mut depth = limit.saturating_sub(2 * COARSE);
        while depth <= limit {
            returned(depth)?;
            depth += FINE;
        }
        crate::task::reclaim_pending();
        check!(
            records() == before,
            "the runs left preopens: {before:?} became {:?}",
            records()
        );
        crate::trace::test!("wasm_wasi_deep_call_soak:INFO:limit_near={limit}");
        Ok(())
    })
}
