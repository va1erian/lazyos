//! Programs run end to end on WebAssembly (stage WA2b): the suite spawns
//! program modules as children of its task, each on a Worker of its own,
//! and reaps them, round after round. Three programs, one per way a
//! program ends: `_start` returns (its Worker goes back to the host's
//! pool), it calls `exit` (it ends inside a call, so its Worker is stopped
//! and a spare takes its place), it traps (the gate sees no call open, and
//! the kernel kills it as `SIGILL`). After the soak the slots, kernel
//! stacks and the uid's quota are where they started.

use alloc::format;

use super::wasm_program::MODULE;
use super::*;
use crate::task;

pub const CASES: &[(&str, Test)] = &[("wasm_program_spawn_exit_soak", spawn_exit_soak)];

/// Rounds of the soak; each runs the three programs once.
const ROUNDS: usize = 200;
/// The status `exit` gives (`syscall 0`'s first word).
const EXIT_CODE: u64 = 7;
/// A trapped program's status: killed by `SIGILL` (`arch/wasm/program.rs`).
const TRAPPED: u64 = 128 + 4;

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
            return Ok(status);
        }
        task::wait_sleep(task::ticks() + 1);
    }
    Err(format!("round {round}: program {child} never ended"))
}

fn spawn_exit_soak() -> Result<(), String> {
    // The suite's task is the programs' parent.
    task::register_kernel();
    task::harness::switch_current(task::KERNEL_TASK);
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
