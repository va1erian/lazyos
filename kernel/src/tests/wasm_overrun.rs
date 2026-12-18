//! The deadline timer's overrun limit on WebAssembly (`arch::wasm::preempt`):
//! a program that holds buffer copies is never taken in its code, so one
//! that spins with no call would hold the one CPU from every other task,
//! input and kill. Past the limit the timer ends it, its copies dropped
//! unsynced, and the machine goes on: native and WASI spinners (a WASI
//! one's copy in its shared memory), and a soak with slots, kernel stacks,
//! quota, buffers and copies back where they started.

use alloc::format;
use alloc::string::String;

use super::wasm_common::{parent, reap, Child, KILLED};
use super::wasm_shared_modules::pinned_forever;
use super::*;
use crate::task;

pub const CASES: &[(&str, Test)] = &[
    ("wasm_overrun_native_spinner_ended", native_spinner_ended),
    ("wasm_overrun_wasi_spinner_ended", wasi_spinner_ended),
    ("wasm_overrun_soak", soak),
];

/// The limit the cases run under: 30 periods (300 ms), so a case takes
/// well under a second; [`Limit`] puts the default back.
const PERIODS: u64 = 30;
/// Rounds of the soak, alternating native and WASI spinners.
const ROUNDS: usize = 8;

/// The overrun limit set to [`PERIODS`] while it lives, however the case
/// returns.
struct Limit;

impl Limit {
    fn short() -> Limit {
        crate::arch::preempt_set_overrun_periods(PERIODS);
        Limit
    }
}

impl Drop for Limit {
    fn drop(&mut self) {
        crate::arch::preempt_set_overrun_periods(crate::arch::PREEMPT_OVERRUN_PERIODS);
    }
}

/// One spinner that holds a copy, ended at the limit: how long it held the
/// CPU, in milliseconds.
fn ended(wasi: bool) -> Result<u64, String> {
    let overruns = crate::arch::preempt_overruns();
    let start = crate::arch::time::cycles();
    let module = pinned_forever(wasi);
    let child = if wasi {
        task::spawn_linux_child_env("wasmovrw", &module[..], &[], &[])
    } else {
        task::spawn_child("wasmovr", &module[..])
    }
    .map_err(String::from)?;
    let guard = Child::new(child);
    let status = reap(child)?;
    guard.reaped();
    let held_ms = (crate::arch::time::cycles() - start) / 1_000_000;
    let ended = crate::arch::preempt_overruns() - overruns;
    check!(
        status.is_none_or(|status| status == KILLED),
        "the spinner ended with {status:?}, not killed"
    );
    check!(ended == 1, "the timer ended {ended} programs, not 1");
    check!(
        !crate::arch::exec::worker_held(child),
        "the reap left the spinner's Worker held"
    );
    // It held the CPU to the limit (the reap's first look came after),
    // and was ended near it: a host that sleeps late is slow, not stuck.
    let limit_ms = PERIODS * 10;
    check!(
        held_ms >= limit_ms,
        "the spinner was ended after {held_ms} ms, before the {limit_ms} ms limit"
    );
    check!(
        held_ms < 20 * limit_ms,
        "the spinner held the CPU {held_ms} ms past a {limit_ms} ms limit"
    );
    Ok(held_ms)
}

fn native_spinner_ended() -> Result<(), String> {
    parent();
    let _limit = Limit::short();
    let held = ended(false)?;
    task::reclaim_pending();
    crate::trace::test!("wasm_overrun_native_spinner_ended:INFO:held_ms={held}");
    Ok(())
}

fn wasi_spinner_ended() -> Result<(), String> {
    parent();
    let _limit = Limit::short();
    let held = ended(true)?;
    task::reclaim_pending();
    crate::trace::test!("wasm_overrun_wasi_spinner_ended:INFO:held_ms={held}");
    Ok(())
}

/// What the soak must give back.
fn counts() -> (usize, usize, u64, u64, u64, (usize, usize)) {
    let uid = crate::ipc::credentials::of(task::current()).uid;
    let stats = crate::ipc::shared::stats();
    (
        task::free_slots(),
        task::diag::live_kstacks(),
        crate::quota::usage(uid, crate::quota::Resource::UserMemory),
        stats.buffers,
        stats.mappings,
        crate::ipc::shared::copy_counts(),
    )
}

fn soak() -> Result<(), String> {
    parent();
    let _limit = Limit::short();
    // One of each first: the pool's Workers are up after them.
    ended(false)?;
    ended(true)?;
    task::reclaim_pending();
    let start = counts();
    for round in 0..ROUNDS {
        ended(round % 2 == 1).map_err(|error| format!("round {round}: {error}"))?;
    }
    task::reclaim_pending();
    let end = counts();
    // The spare ranges are the memories' and go with them: copies and
    // spares both come back.
    check!(
        end == start,
        "slots, stacks, memory, buffers, mappings, copies: {start:?} became {end:?}"
    );
    crate::trace::test!("wasm_overrun_soak:INFO:rounds={ROUNDS}");
    Ok(())
}
