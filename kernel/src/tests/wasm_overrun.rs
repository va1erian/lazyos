//! The deadline timer's overrun limit on WebAssembly (`arch::wasm::preempt`):
//! a program that holds buffer copies is never taken in its code at its
//! deadline, so one that spins with no call would hold the one CPU from
//! every other task, input and kill. Past the limit the timer ends a
//! program's only thread, its copies dropped unsynced, and the machine
//! goes on: native and WASI spinners (a WASI one's copy in its shared
//! memory), and a soak with slots, kernel stacks, quota, buffers and
//! copies back where they started. One of several threads (stage WA4b) is
//! taken instead, its program left running: a thread that computes past
//! the limit while its program holds a copy, its sibling given the CPU,
//! the program ending well, in rounds with everything flat after them; a
//! creator that spins before its new thread first ran is taken too.

use alloc::format;
use alloc::string::String;

use super::wasm_common::{parent, reap, reap_status, Child, OverrunLimit, KILLED};
use super::wasm_shared_modules::pinned_forever;
use super::wasm_threads_modules::{module, Asm, EXIT, FIN, STARTED, TURN, WORD};
use super::wasm_wasi::{ARGS, ENV};
use super::wasm_wasi_copies::{create, H1_AT, VA_AT};
use super::*;
use crate::task;

pub const CASES: &[(&str, Test)] = &[
    ("wasm_overrun_native_spinner_ended", native_spinner_ended),
    ("wasm_overrun_wasi_spinner_ended", wasi_spinner_ended),
    ("wasm_overrun_soak", soak),
    ("wasm_overrun_thread_taken", thread_taken),
    ("wasm_overrun_creator_taken", creator_taken),
];

/// The limit the cases run under: 30 periods (300 ms), so a case takes
/// well under a second; [`OverrunLimit`] puts the default back.
const PERIODS: u64 = 30;
/// Rounds of the soak, alternating native and WASI spinners.
const ROUNDS: usize = 8;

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
    let _limit = OverrunLimit::set(PERIODS);
    let held = ended(false)?;
    task::reclaim_pending();
    crate::trace::test!("wasm_overrun_native_spinner_ended:INFO:held_ms={held}");
    Ok(())
}

fn wasi_spinner_ended() -> Result<(), String> {
    parent();
    let _limit = OverrunLimit::set(PERIODS);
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
    let _limit = OverrunLimit::set(PERIODS);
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

/// Timed waits `_start` makes while its thread spins on after the first
/// overrun: each needs the CPU, which only a take gives it.
const WAITS: i32 = 20;

/// `_start` maps a copy, starts a thread and sleeps (timed waits on
/// [`TURN`], which nothing notifies) until the thread has started; the
/// thread spins in its own code until [`WORD`] is 1, which only `_start`
/// sets (a notify could hand `_start` the CPU instead: none comes before
/// the spin). `_start` then makes [`WAITS`] more 1 ms waits, sets the
/// word, waits for the thread's [`FIN`] and ends the program with 0.
/// Ended at the overrun instead, the program would end killed; pinned
/// again after the overrun's take, each of those waits would cost a
/// whole limit and an overrun.
fn threaded_spinner() -> alloc::vec::Vec<u8> {
    let mut start = Asm::default();
    create(&mut start, 4096, VA_AT, H1_AT, 31);
    start.spawn(
        |a| {
            a.i32(0);
        },
        1,
    );
    // block, loop: out once STARTED is 1, else a 1 ms wait and around.
    start.op(&[0x02, 0x40, 0x03, 0x40]);
    start.load(STARTED).i32(1).op(&[0x46, 0x0d, 1]);
    start
        .i32(TURN)
        .i32(0)
        .i64(1_000_000)
        .wait32(0)
        .op(&[0x1a, 0x0c, 0]);
    start.op(&[0x0b, 0x0b]);
    start.repeat(1, WAITS, |a| {
        a.i32(TURN).i32(0).i64(1_000_000).wait32(0).op(&[0x1a]);
    });
    start.store_with(WORD, |a| {
        a.i32(1);
    });
    start.wait_for(FIN, 0, |a| {
        a.i32(1);
    });
    start.i32(0).call(EXIT);
    let mut thread = Asm::default();
    thread.store_with(STARTED, |a| {
        a.i32(1);
    });
    // block, loop: out once WORD is 1, else around, with no call.
    thread.op(&[0x02, 0x40, 0x03, 0x40]);
    thread
        .load(WORD)
        .i32(1)
        .op(&[0x46, 0x0d, 1, 0x0c, 0, 0x0b, 0x0b]);
    thread.store_with(FIN, |a| {
        a.i32(1);
    });
    thread.notify(FIN, 1);
    module(&start, &thread)
}

/// One threaded spinner run to its end: the overrun takes its spinning
/// thread once, the deadline takes it from then on (as any thread), and
/// no program is ended. How long it ran, in milliseconds.
fn taken_once(bytes: &[u8]) -> Result<u64, String> {
    run_taken(bytes, true)
}

/// [`taken_once`]; `paced` says whether the deadline must take the thread
/// after its overrun too (a creator that calls at once once its thread
/// ran need not be).
fn run_taken(bytes: &[u8], paced: bool) -> Result<u64, String> {
    let (ended, overrun, takes) = (
        crate::arch::preempt_overruns(),
        crate::arch::preempt_overrun_takes(),
        crate::arch::preempt_takes(),
    );
    let start = crate::arch::time::cycles();
    let child =
        task::spawn_linux_child_env("wasmovrt", bytes, &ARGS, &ENV).map_err(String::from)?;
    let guard = Child::new(child);
    let status = reap_status(child, "threaded spinner")?;
    guard.reaped();
    let ran_ms = (crate::arch::time::cycles() - start) / 1_000_000;
    let ended = crate::arch::preempt_overruns() - ended;
    let overrun = crate::arch::preempt_overrun_takes() - overrun;
    let takes = crate::arch::preempt_takes() - takes;
    check!(
        status == 0,
        "the threaded program ended with {status}, not 0"
    );
    check!(ended == 0, "the timer ended {ended} programs, not 0");
    check!(
        overrun == 1,
        "{overrun} overruns took the spinning thread, not 1 (pinned again after a take?)"
    );
    check!(
        !paced || takes > overrun,
        "the deadline never took the thread after its overrun ({takes} takes)"
    );
    // One limit, then the waits at the deadlines' pace: far below the
    // limit per wait that pinning again would cost.
    let limit_ms = PERIODS * 10;
    check!(
        ran_ms < 5 * limit_ms,
        "the program ran {ran_ms} ms, past five {limit_ms} ms limits"
    );
    Ok(ran_ms)
}

fn thread_taken() -> Result<(), String> {
    parent();
    let _limit = OverrunLimit::set(PERIODS);
    let bytes = threaded_spinner();
    let first = taken_once(&bytes)?;
    task::reclaim_pending();
    let start = counts();
    for round in 0..ROUNDS {
        taken_once(&bytes).map_err(|error| format!("round {round}: {error}"))?;
    }
    task::reclaim_pending();
    let end = counts();
    check!(
        end == start,
        "slots, stacks, memory, buffers, mappings, copies: {start:?} became {end:?}"
    );
    crate::trace::test!("wasm_overrun_thread_taken:INFO:rounds={ROUNDS} first_ms={first}");
    Ok(())
}

/// `_start` maps a copy, starts a thread and at once spins in its own code
/// until [`WORD`] is 1, which only the thread sets: the thread has not run
/// yet, so the overrun must count it as a sibling (its program word is
/// set at the spawn), take `_start` and give the thread the CPU. Ended
/// instead, the program ends killed.
fn creator_spinner() -> alloc::vec::Vec<u8> {
    let mut start = Asm::default();
    create(&mut start, 4096, VA_AT, H1_AT, 31);
    start.spawn(
        |a| {
            a.i32(0);
        },
        1,
    );
    // block, loop: out once WORD is 1, else around, with no call.
    start.op(&[0x02, 0x40, 0x03, 0x40]);
    start
        .load(WORD)
        .i32(1)
        .op(&[0x46, 0x0d, 1, 0x0c, 0, 0x0b, 0x0b]);
    start.wait_for(FIN, 0, |a| {
        a.i32(1);
    });
    start.i32(0).call(EXIT);
    let mut thread = Asm::default();
    thread.store_with(WORD, |a| {
        a.i32(1);
    });
    thread.store_with(FIN, |a| {
        a.i32(1);
    });
    thread.notify(FIN, 1);
    module(&start, &thread)
}

fn creator_taken() -> Result<(), String> {
    parent();
    let _limit = OverrunLimit::set(PERIODS);
    let bytes = creator_spinner();
    run_taken(&bytes, false)?;
    task::reclaim_pending();
    let start = counts();
    for round in 0..ROUNDS {
        run_taken(&bytes, false).map_err(|error| format!("round {round}: {error}"))?;
    }
    task::reclaim_pending();
    let end = counts();
    check!(
        end == start,
        "slots, stacks, memory, buffers, mappings, copies: {start:?} became {end:?}"
    );
    Ok(())
}
