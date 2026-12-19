//! A WASI thread reaped before it ever ran (stage WA4b): its program word
//! is set at its spawn (`arch::wasm::exec::adopt_thread`), so the reap
//! must clear it, or the slot's next task would sync a dead program's
//! copies at its first tick. Correctness and stress in one: a program
//! that spawns a thread and ends at once, in rounds, after which no free
//! slot still records a program.

use alloc::string::String;
use alloc::vec::Vec;

use super::wasm_common::{parent, reap_status};
use super::wasm_threads_modules::*;
use super::wasm_wasi::{ARGS, ENV};
use super::*;
use crate::task;

pub const CASES: &[(&str, Test)] = &[("wasm_threads_unrun_reaped", unrun_reaped)];

/// Rounds of the case.
const ROUNDS: usize = 20;

/// `_start` spawns a thread and ends the program before it first runs.
fn spawn_then_exit() -> Vec<u8> {
    let mut start = Asm::default();
    start.spawn(
        |a| {
            a.i32(0);
        },
        1,
    );
    start.i32(0).call(EXIT);
    let mut thread = Asm::default();
    thread.store_with(WORD, |a| {
        a.i32(1);
    });
    module(&start, &thread)
}

/// The slots no task holds that still record a program memory.
fn stale_words() -> Vec<usize> {
    (1..task::MAX_TASKS)
        .filter(|&slot| {
            task::harness::state(slot).is_none() && crate::arch::exec::program_recorded(slot)
        })
        .collect()
}

fn unrun_reaped() -> Result<(), String> {
    parent();
    let bytes = spawn_then_exit();
    for round in 0..ROUNDS {
        let child =
            task::spawn_linux_child_env("wasiunrun", &bytes, &ARGS, &ENV).map_err(String::from)?;
        let status = reap_status(child, "spawning program")?;
        task::reclaim_pending();
        check!(
            status == 0,
            "round {round}: the program ended with {status}"
        );
        let stale = stale_words();
        check!(
            stale.is_empty(),
            "round {round}: free slots {stale:?} still record a program (child {child})"
        );
    }
    Ok(())
}
