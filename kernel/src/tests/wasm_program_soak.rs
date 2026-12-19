//! Programs run end to end on WebAssembly (stage WA2b): the suite spawns
//! program modules as children of its task, each on a Worker of its own,
//! and reaps them, round after round. Three programs, one per way a
//! program ends: `_start` returns (its Worker goes back to the host's
//! pool), it calls `exit` (it ends inside a call, so its Worker is stopped
//! and a spare takes its place), it traps (the gate sees no call open, and
//! the kernel kills it as `SIGILL`). After the soak the slots, kernel
//! stacks and the uid's quota are where they started.

use alloc::format;

use super::wasm_common::{parent, TRAPPED};
use super::wasm_modules::{self, EXIT, SBRK};
use super::wasm_program::MODULE;
use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::quota::{self, Resource};
use crate::task::{self, TaskState};

pub const CASES: &[(&str, Test)] = &[
    ("wasm_program_spawn_exit_soak", spawn_exit_soak),
    ("wasm_program_sbrk_within_reserve", sbrk_within_reserve),
    ("wasm_program_deep_call_soak", deep_call_soak),
];

/// Rounds of the soak; each runs the three programs once.
const ROUNDS: usize = 200;
/// The status `exit` gives (`syscall 0`'s first word).
const EXIT_CODE: u64 = 7;
/// A trapped program's status: killed by `SIGILL` (`arch/wasm/program.rs`).

/// `MODULE` up to its code section (its last 6 bytes), then `code`.
fn with_code(code: &[u8]) -> Vec<u8> {
    let mut bytes = MODULE[..MODULE.len() - 6].to_vec();
    bytes.extend_from_slice(code);
    bytes
}

/// `_start` calls `syscall(0, 7, 0, 0, 0, 0, 0)` (exit 7), then drops its
/// result: a call that never returns.
fn exiting() -> Vec<u8> {
    let mut body = alloc::vec![0x00]; // no locals
    body.extend_from_slice(&[0x42, 0x00, 0x42, EXIT_CODE as u8]);
    for _ in 0..5 {
        body.extend_from_slice(&[0x42, 0x00]);
    }
    body.extend_from_slice(&[0x10, 0x00, 0x1a, 0x0b]); // call 0, drop, end
    let mut code = alloc::vec![0x0a, body.len() as u8 + 2, 0x01, body.len() as u8];
    code.extend_from_slice(&body);
    with_code(&code)
}

/// `_start` is `unreachable`.
fn trapping() -> Vec<u8> {
    with_code(&[0x0a, 0x05, 0x01, 0x03, 0x00, 0x00, 0x0b])
}

/// Spawn `module` as a child and wait for its status.
fn run(round: usize, module: &[u8]) -> Result<u64, String> {
    let child = task::spawn_child("wasmsoak", module)
        .map_err(|error| format!("round {round}: spawn: {error}"))?;
    for _ in 0..2_000 {
        if let Some(status) = task::reap_child_slot(child) {
            // Its Worker goes at the reap (`exec::reaped`), whether it
            // returned, ended inside a call or trapped.
            check!(
                !crate::arch::exec::worker_held(child),
                "round {round}: the reap left program {child}'s Worker held"
            );
            return Ok(status);
        }
        task::wait_sleep(task::ticks() + 1);
    }
    Err(format!("round {round}: program {child} never ended"))
}

fn spawn_exit_soak() -> Result<(), String> {
    parent();
    let uid = crate::ipc::credentials::of(task::current()).uid;
    let memory = || crate::quota::usage(uid, crate::quota::Resource::UserMemory);
    let (exits, traps) = (exiting(), trapping());
    // One round first: the first spare and pool Workers are up after it.
    run(0, &MODULE[..])?;
    task::reclaim_pending();
    let (free, stacks, charged) = (task::free_slots(), task::diag::live_kstacks(), memory());
    for round in 0..ROUNDS {
        let returned = run(round, &MODULE[..])?;
        check!(
            returned == 0,
            "round {round}: a returning program gave {returned}"
        );
        let exited = run(round, &exits)?;
        check!(exited == EXIT_CODE, "round {round}: exit gave {exited}");
        let trapped = run(round, &traps)?;
        check!(trapped == TRAPPED, "round {round}: a trap gave {trapped}");
        if (round + 1) % 50 == 0 {
            crate::trace::test!("wasm_program_spawn_exit_soak:INFO:rounds={}", round + 1);
        }
    }
    task::reclaim_pending();
    check!(task::free_slots() == free, "task slots leaked");
    check!(task::diag::live_kstacks() == stacks, "kernel stacks leaked");
    check!(
        memory() == charged,
        "the uid's program memory charge leaked"
    );
    Ok(())
}

/// A uid of the suite's own, so its quota shows only these programs.
const UID: u32 = 0x5a5b;
const MIB: i64 = 1 << 20;

/// A program's memory never shrinks, and its loader reserved its whole
/// maximum: a program that grew its break by 1 MiB and asked to give it
/// back (refused: native `sbrk` only grows) ends well with nothing charged
/// past the reservation, and all of it comes back when its space is freed.
fn sbrk_within_reserve() -> Result<(), String> {
    parent();
    let module = wasm_modules::calls(&[(SBRK, MIB), (SBRK, -MIB), (EXIT, 0)]);
    let memory = || quota::usage(UID, Resource::UserMemory);
    let before = memory();
    let child = task::spawn_child("wasmbrk", &module[..]).map_err(String::from)?;
    // Its own uid, before it first runs: its `sbrk` charges that uid.
    credentials::set(child, Cred::new(UID, UID, 0, 0, 0));
    let mut done = false;
    for _ in 0..2_000 {
        if task::harness::state(child) == Some(TaskState::Done) {
            done = true;
            break;
        }
        task::wait_sleep(task::ticks() + 1);
    }
    check!(done, "the program never ended");
    let held = memory() - before;
    let status = task::reap_child_slot(child);
    check!(status == Some(0), "the program ended with {status:?}");
    check!(
        held == 0,
        "the uid was charged {held} bytes past its program's reservation"
    );
    check!(
        memory() == before,
        "freeing the space left {} bytes charged",
        memory() - before
    );
    Ok(())
}

/// A program recurses ever deeper and calls the kernel at the bottom. A
/// coarse sweep finds where the engine's stack runs out; a fine one then
/// walks the last stretch below it a few frames at a time, so some run
/// makes its call with almost no stack left, where only the gate's
/// reserve (`arch/wasm/probe.rs`) keeps the overflow out of the kernel.
/// Each run returns or traps as the program's own fault; none may stop
/// the kernel inside a call (which ends the suite).
fn deep_call_soak() -> Result<(), String> {
    const COARSE: u32 = 1_000;
    const FINE: u32 = 4;
    const MAX: u32 = 600_000;
    parent();
    let mut limit = COARSE;
    while deep_call(limit)? {
        limit += COARSE;
        check!(limit <= MAX, "the sweep never reached the stack's limit");
    }
    check!(
        limit > COARSE,
        "the stack ran out within the first {COARSE} frames: no sweep below it"
    );
    let mut depth = limit.saturating_sub(2 * COARSE);
    while depth <= limit {
        deep_call(depth)?;
        depth += FINE;
    }
    crate::trace::test!("wasm_program_deep_call_soak:INFO:limit_near={limit}");
    Ok(())
}

/// Run the deep caller at `depth`: whether it returned (false: it trapped).
fn deep_call(depth: u32) -> Result<bool, String> {
    match run(depth as usize, &wasm_modules::deep_call(depth))? {
        0 => Ok(true),
        TRAPPED => Ok(false),
        other => Err(format!("depth {depth}: status {other}")),
    }
}
