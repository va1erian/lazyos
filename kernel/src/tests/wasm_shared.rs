//! Shared buffers between programs on WebAssembly (stage WA2c,
//! docs/arch-abstraction-plan.md 5.3, decision 1): a program's memory is its
//! own, so each mapper holds a copy of the buffer inside it, and the copies
//! meet the buffer's frames at their Worker's handoffs (`ipc::shared::copies`). A writer
//! creates a buffer and writes a word; a reader given a handle maps it, finds
//! the word and answers in the next; the writer sees the answer at its next
//! call. A churn of creates and closes keeps its memory flat. The soak runs
//! both many times and checks slots, kernel stacks, quota, buffers and
//! copies end where they started.

use alloc::format;
use alloc::string::String;

use super::wasm_common::{parent, reap_status, wait_for, Child};
use super::wasm_shared_modules::{self as modules, CALL_FAILED};
use super::*;
use crate::ipc::handles::{self, HandleKind};
use crate::ipc::shared;
use crate::task;

pub const CASES: &[(&str, Test)] = &[
    ("wasm_shared_buffer_copy_per_mapper", copy_per_mapper),
    (
        "wasm_shared_buffer_wasi_copy_per_mapper",
        wasi_copy_per_mapper,
    ),
    ("wasm_shared_buffer_churn_stays_flat", churn_stays_flat),
    ("wasm_shared_buffer_soak", soak),
    ("wasm_shared_buffer_call_cost", call_cost),
    (
        "wasm_shared_buffer_kernel_write_in_parked_call",
        kernel_write_in_parked_call,
    ),
    ("wasm_shared_buffer_churn_varied_sizes", churn_varied_sizes),
    (
        "wasm_shared_buffer_refused_create_keeps_memory",
        refused_create_keeps_memory,
    ),
    (
        "wasm_shared_buffer_last_write_before_exit",
        last_write_before_exit,
    ),
    ("wasm_shared_buffer_copies_or_frames", copies_or_frames),
    (
        "wasm_shared_buffer_self_grown_gets_no_copy",
        self_grown_gets_no_copy,
    ),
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

/// The buffer `slot`'s handle 0 names, once it has one.
fn buffer_of(slot: usize) -> Option<u64> {
    let entry = handles::get_for_task(slot, 0).ok()?;
    (entry.kind == HandleKind::Buffer).then_some(entry.object_id)
}

/// One writer and one reader, the reader given the writer's buffer.
fn exchange(round: usize) -> Result<(), String> {
    exchange_with(round, &modules::writer(MINE, ANSWER, PATIENCE), false)
}

/// [`exchange`] with the writer `writer` (native, or a WASI program that
/// makes native calls, `wasi`: its copy in a shared memory). A check that fails
/// kills and reaps the programs it started (`Child`).
fn exchange_with(round: usize, writer: &[u8], wasi: bool) -> Result<(), String> {
    let writer = if wasi {
        task::spawn_linux_child_env("wasmshww", writer, &[], &[])
    } else {
        task::spawn_child("wasmshw", writer)
    }
    .map_err(|error| format!("round {round}: spawn the writer: {error}"))?;
    let writer_guard = Child::new(writer);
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
    let reader = Child::new(reader.map_err(|error| format!("round {round}: {error}"))?);
    let read = reap_status(reader.slot(), "reader")?;
    reader.reaped();
    check!(read == 0, "round {round}: the reader ended with {read}");
    let wrote = reap_status(writer_guard.slot(), "writer")?;
    writer_guard.reaped();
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

/// [`copy_per_mapper`] with a WASI writer that imports `lazyos.syscall`:
/// its copy is in the shared memory the host made for it (stage WA4a).
fn wasi_copy_per_mapper() -> Result<(), String> {
    parent();
    let before = held();
    exchange_with(0, &modules::wasi_writer(MINE, ANSWER, PATIENCE), true)?;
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
    let status = reap_status(child, "churn")?;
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

/// Calls of the call-cost programs.
const CALLS: i64 = 20_000;

/// Runs of each call-cost program, alternating; the best of each counts.
const RUNS: usize = 3;

/// Nanoseconds from spawning `module` to reaping it, which must end with
/// 0. On the host's clock (`cycles`): `monotonic_ns` holds still while a
/// tick is overdue, which a loaded host makes common.
fn run_timed(name: &'static str, module: &[u8]) -> Result<u64, String> {
    let start = crate::arch::time::cycles();
    let child = task::spawn_child(name, module).map_err(String::from)?;
    let status = reap_status(child, name)?;
    check!(status == 0, "{name} ended with {status}");
    Ok(crate::arch::time::cycles().wrapping_sub(start))
}

/// What a call costs a program that holds a 64 KiB copy, against one that
/// holds none (an INFO line: the copies are kept exact at every call).
fn call_cost() -> Result<(), String> {
    parent();
    let (plain_module, copy_module) =
        (modules::caller(0, CALLS), modules::caller(64 * 1024, CALLS));
    // The two alternate, so a host that slows down partway (the full suite
    // has seen either program's calls cost half again) slows both; the best
    // run of each counts, the one the host disturbed least.
    let (mut plain, mut copy) = (u64::MAX, u64::MAX);
    for _ in 0..RUNS {
        plain = plain.min(run_timed("wasmcc0", &plain_module[..])?);
        copy = copy.min(run_timed("wasmcc1", &copy_module[..])?);
    }
    task::reclaim_pending();
    let per = |ns: u64| ns / CALLS as u64;
    crate::trace::test!(
        "wasm_shared_buffer_call_cost:INFO:ns_per_call plain={} copy64k={}",
        per(plain),
        per(copy)
    );
    // A call that does not hand over touches no copy: holding one costs
    // next to nothing (before the review a 64 KiB copy cost half again).
    // Relative and generous, for a loaded host.
    check!(
        per(copy) <= per(plain) + per(plain) / 4 + 5_000,
        "a call holding a 64 KiB copy costs {} ns, one holding none {} ns",
        per(copy),
        per(plain)
    );
    Ok(())
}

/// What the parker's copy holds at its result block before the call.
const SENTINEL: i64 = 0x5eed_c0de_00ff;

/// The kernel writes into a program's copy in a call that parks, while
/// another mapper changes the buffer: both writes survive, in the
/// program's copy and in the buffer's frames.
fn kernel_write_in_parked_call() -> Result<(), String> {
    parent();
    let before = held();
    let parker = task::spawn_child("wasmshp", &modules::parker(MINE, SENTINEL, ANSWER, 100)[..])
        .map_err(String::from)?;
    let mut object = None;
    // The parker's word reaches the frames when its Worker parks.
    let parked = wait_for(2_000, || {
        object = buffer_of(parker);
        object.and_then(|id| shared::harness::word(id, 0)) == Some(MINE as u64)
    });
    check!(
        parked,
        "the parker never parked with its word in the buffer"
    );
    let object = object.ok_or("no buffer")?;
    // The suite's own handle keeps the buffer once the parker is gone.
    let kept = crate::arch::irq::without(|| {
        let reader = task::spawn_child("wasmshr", &modules::reader(0, MINE, ANSWER)[..])?;
        let given = shared::harness::give(object, reader).map_err(|e| String::from(e.message()))?;
        check!(given == 0, "the reader's handle is {given}, not 0");
        let kept = shared::harness::give(object, task::current())
            .map_err(|e| String::from(e.message()))?;
        Ok::<_, String>((reader, kept))
    });
    let (reader, kept) = kept?;
    let read = reap_status(reader, "reader")?;
    check!(read == 0, "the reader ended with {read}");
    let status = reap_status(parker, "parker")?;
    let frames = (
        shared::harness::word(object, modules::RESULT_IN_COPY),
        shared::harness::word(object, 8),
    );
    shared::close(kept).map_err(|e| String::from(e.message()))?;
    task::reclaim_pending();
    check!(
        status == 0,
        "the parker ended with {status} ({} is a lost kernel write)",
        modules::LOST_WRITE
    );
    check!(
        frames.0 != Some(SENTINEL as u64) && frames.1 == Some(ANSWER as u64),
        "the buffer holds {frames:x?}, not the kernel's result and the reader's answer"
    );
    let after = held();
    check!(
        after == before,
        "buffers, mappings, copies: {before:?} became {after:?}"
    );
    Ok(())
}

/// Run `module` as a child to its end, which must be 0, with buffers,
/// mappings and copies where they were.
fn run_flat(name: &'static str, module: &[u8]) -> Result<(), String> {
    parent();
    let before = held();
    let child = task::spawn_child(name, module).map_err(String::from)?;
    let status = reap_status(child, name)?;
    task::reclaim_pending();
    check!(
        status == 0,
        "{name} ended with {status} (see `wasm_shared_modules`' statuses)"
    );
    let after = held();
    check!(
        after == before,
        "buffers, mappings, copies: {before:?} became {after:?}"
    );
    Ok(())
}

/// Two buffers of sizes that go up and down, made and closed 300 times:
/// the break grows by no more than the largest pair (24 pages) and a
/// page of alignment.
fn churn_varied_sizes() -> Result<(), String> {
    run_flat("wasmshv", &modules::churn_varied(300, 25 * 4096)[..])
}

/// Creates refused by the per-process quota move no break.
fn refused_create_keeps_memory() -> Result<(), String> {
    let most = shared::MAX_BUFFERS_PER_PROCESS as i64;
    run_flat("wasmshq", &modules::refused(most, 5)[..])
}

/// What the exiter writes just before `exit`.
const LAST: i64 = 0x5eed_c0de_0003;

/// A program's write just before it calls `exit` reaches the buffer, as
/// on shared frames (the suite holds a handle, so the buffer outlives it).
fn last_write_before_exit() -> Result<(), String> {
    parent();
    let before = held();
    let child =
        task::spawn_child("wasmshx", &modules::exiter(MINE, LAST, 50)[..]).map_err(String::from)?;
    let mut object = None;
    let seen = wait_for(2_000, || {
        object = buffer_of(child);
        object.is_some()
    });
    check!(seen, "the exiter never made its buffer");
    let object = object.ok_or("no buffer")?;
    let kept =
        shared::harness::give(object, task::current()).map_err(|e| String::from(e.message()))?;
    let status = reap_status(child, "exiter")?;
    let last = shared::harness::word(object, 16);
    shared::close(kept).map_err(|e| String::from(e.message()))?;
    task::reclaim_pending();
    check!(status == 0, "the exiter ended with {status}");
    check!(
        last == Some(LAST as u64),
        "the buffer holds {last:x?} where the exiter wrote last"
    );
    let after = held();
    check!(
        after == before,
        "buffers, mappings, copies: {before:?} became {after:?}"
    );
    Ok(())
}

/// Where frames cannot be mapped twice, a buffer is copies or frames: a
/// program may not copy a buffer the suite's task maps as frames, and the
/// suite's task may not map one a program holds a copy of.
fn copies_or_frames() -> Result<(), String> {
    parent();
    let before = held();
    let mine = shared::create(4096).map_err(|e| String::from(e.message()))?;
    let object = handles::get_for_task(task::current(), mine)
        .map_err(|_| String::from("no entry for the suite's buffer"))?
        .object_id;
    let reader = crate::arch::irq::without(|| {
        let reader = task::spawn_child("wasmshr", &modules::reader(0, MINE, ANSWER)[..])?;
        shared::harness::give(object, reader).map_err(|e| String::from(e.message()))?;
        Ok::<_, String>(reader)
    })?;
    let read = reap_status(reader, "reader")?;
    shared::close(mine).map_err(|e| String::from(e.message()))?;
    check!(
        read == CALL_FAILED,
        "the reader of a frame-mapped buffer ended with {read}, not {CALL_FAILED}"
    );
    // The writer waits 50 ticks for an answer no one gives, then ends.
    let writer = task::spawn_child("wasmshw", &modules::writer(MINE, ANSWER, 50)[..])
        .map_err(String::from)?;
    let mut object = None;
    let made = wait_for(2_000, || {
        object = buffer_of(writer);
        object.is_some()
    });
    check!(made, "the writer never made its buffer");
    let object = object.ok_or("no buffer")?;
    let kept =
        shared::harness::give(object, task::current()).map_err(|e| String::from(e.message()))?;
    let mapped = shared::map(kept);
    shared::close(kept).map_err(|e| String::from(e.message()))?;
    reap_status(writer, "writer")?;
    task::reclaim_pending();
    check!(
        mapped.is_err(),
        "the suite's task mapped frames of a buffer a program holds a copy of"
    );
    let after = held();
    check!(
        after == before,
        "buffers, mappings, copies: {before:?} became {after:?}"
    );
    Ok(())
}

/// A program that grew its memory itself gets no copy: the host moves no
/// break over bytes the program took (`aspace::grow`), so the create is
/// refused rather than placed inside them.
fn self_grown_gets_no_copy() -> Result<(), String> {
    parent();
    let before = held();
    let child =
        task::spawn_child("wasmshg", &modules::grown_then_create()[..]).map_err(String::from)?;
    let status = reap_status(child, "grower")?;
    task::reclaim_pending();
    check!(
        status == CALL_FAILED,
        "the self-grown program ended with {status}, not {CALL_FAILED}"
    );
    let after = held();
    check!(
        after == before,
        "buffers, mappings, copies: {before:?} became {after:?}"
    );
    Ok(())
}
