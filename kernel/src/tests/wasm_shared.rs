//! Shared buffers between programs on WebAssembly (stage WA2c,
//! docs/arch-abstraction-plan.md 5.3, decision 1): a program's memory is its
//! own, so each mapper holds a copy of the buffer inside it, and the copies
//! meet the buffer's frames at the gate (`ipc::shared::copies`). A writer
//! creates a buffer and writes a word; a reader given a handle maps it, finds
//! the word and answers in the next; the writer sees the answer at its next
//! call. A churn of creates and closes keeps its memory flat. The soak runs
//! both many times and checks slots, kernel stacks, quota, buffers and
//! copies end where they started.

use alloc::format;
use alloc::string::String;

use super::wasm_shared_modules::{self as modules, CALL_FAILED};
use super::*;
use crate::ipc::handles::{self, HandleKind};
use crate::ipc::shared;
use crate::task;

pub const CASES: &[(&str, Test)] = &[
    ("wasm_shared_buffer_copy_per_mapper", copy_per_mapper),
    ("wasm_shared_buffer_churn_stays_flat", churn_stays_flat),
    ("wasm_shared_buffer_soak", soak),
];

/// The writer's word and the reader's answer.
const MINE: i64 = 0x5eed_c0de_0001;
const ANSWER: i64 = 0x5eed_c0de_0002;
/// Ticks the writer waits for the answer.
const PATIENCE: i64 = 1_000;
/// Where a program's heap starts: the end of its 17 initial pages.
const HEAP_START: u64 = 17 * 65536;
/// Rounds of the soak.
const ROUNDS: usize = 40;

/// The suite's task, made the programs' parent.
fn parent() {
    task::register_kernel();
    task::harness::switch_current(task::KERNEL_TASK);
}

/// Sleep a tick at a time until `done` holds, at most `ticks` times.
fn wait_for(ticks: usize, mut done: impl FnMut() -> bool) -> bool {
    for _ in 0..ticks {
        if done() {
            return true;
        }
        task::wait_sleep(task::ticks() + 1);
    }
    done()
}

/// Wait for program `child` to end and reap it: its status.
fn reap(child: usize, what: &str) -> Result<u64, String> {
    let mut status = None;
    wait_for(4_000, || {
        status = task::reap_child_slot(child);
        status.is_some()
    });
    status.ok_or_else(|| format!("the {what} never ended"))
}

/// The buffer `slot`'s handle 0 names, once it has one.
fn buffer_of(slot: usize) -> Option<u64> {
    let entry = handles::get_for_task(slot, 0).ok()?;
    (entry.kind == HandleKind::Buffer).then_some(entry.object_id)
}

/// One writer and one reader, the reader given the writer's buffer.
fn exchange(round: usize) -> Result<(), String> {
    let writer = task::spawn_child("wasmshw", &modules::writer(MINE, ANSWER, PATIENCE)[..])
        .map_err(|error| format!("round {round}: spawn the writer: {error}"))?;
    let mut object = None;
    // The writer's word reaches the buffer at its first `CLOCK` after it.
    let written = wait_for(2_000, || {
        object = buffer_of(writer);
        object.and_then(|id| shared::harness::word(id, 0)) == Some(MINE as u64)
    });
    check!(
        written,
        "round {round}: the writer's word never reached its buffer"
    );
    let object = object.ok_or("no buffer")?;
    let (table, va) =
        shared::harness::mapping_of(writer, object).ok_or("the writer has no mapping")?;
    check!(
        shared::is_copy(table, va) && (HEAP_START..1 << 30).contains(&va),
        "round {round}: the writer's mapping at {va:#x} is not a copy in its memory"
    );
    // The reader runs only after it holds the handle: nothing switches
    // tasks with the mask closed.
    let reader = crate::arch::irq::without(|| {
        let reader = task::spawn_child("wasmshr", &modules::reader(0, MINE, ANSWER)[..])?;
        match shared::harness::give(object, reader) {
            Ok(0) => Ok(reader),
            Ok(other) => Err(format!("the reader's handle is {other}, not 0")),
            Err(error) => Err(String::from(error.message())),
        }
    });
    let reader = reader.map_err(|error| format!("round {round}: {error}"))?;
    let read = reap(reader, "reader")?;
    check!(read == 0, "round {round}: the reader ended with {read}");
    let wrote = reap(writer, "writer")?;
    check!(wrote == 0, "round {round}: the writer ended with {wrote}");
    Ok(())
}

/// What the cases must give back: buffers, mappings, copies and spares.
fn held() -> (u64, u64, (usize, usize)) {
    let stats = shared::stats();
    (stats.buffers, stats.mappings, shared::copy_counts())
}

fn copy_per_mapper() -> Result<(), String> {
    parent();
    let before = held();
    exchange(0)?;
    task::reclaim_pending();
    let after = held();
    check!(
        after == before,
        "buffers, mappings, copies: {before:?} became {after:?}"
    );
    Ok(())
}

/// A program that creates and closes a 20 KiB buffer `rounds` times.
fn churn(rounds: i64) -> Result<(), String> {
    let child = task::spawn_child("wasmshc", &modules::churn(rounds, 20 * 1024)[..])
        .map_err(String::from)?;
    let status = reap(child, "churn")?;
    check!(
        status == 0,
        "the churn ended with {status} ({} is a failed call)",
        CALL_FAILED
    );
    Ok(())
}

fn churn_stays_flat() -> Result<(), String> {
    parent();
    let before = held();
    churn(500)?;
    task::reclaim_pending();
    let after = held();
    check!(
        after == before,
        "buffers, mappings, copies: {before:?} became {after:?}"
    );
    Ok(())
}

fn soak() -> Result<(), String> {
    parent();
    let uid = crate::ipc::credentials::of(task::current()).uid;
    let memory = || crate::quota::usage(uid, crate::quota::Resource::UserMemory);
    let kernel = || crate::quota::usage(uid, crate::quota::Resource::KernelMemory);
    // One round first: the pool's Workers are up after it.
    exchange(0)?;
    task::reclaim_pending();
    let start = (
        task::free_slots(),
        task::diag::live_kstacks(),
        memory(),
        kernel(),
        held(),
    );
    for round in 0..ROUNDS {
        exchange(round)?;
        churn(20)?;
        if (round + 1) % 10 == 0 {
            crate::trace::test!("wasm_shared_buffer_soak:INFO:rounds={}", round + 1);
        }
    }
    task::reclaim_pending();
    let end = (
        task::free_slots(),
        task::diag::live_kstacks(),
        memory(),
        kernel(),
        held(),
    );
    check!(
        end == start,
        "slots, stacks, memory, kernel memory, buffers: {start:?} became {end:?}"
    );
    Ok(())
}
