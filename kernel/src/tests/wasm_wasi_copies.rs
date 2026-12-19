//! Buffer copies in a memory its program grows itself (stage WA4b): a
//! WASI program's libc grows its memory with `memory.grow`, so the kernel
//! puts a copy at the memory's end (`ipc::shared::copies::place_at_end`)
//! and the memory has no maximum above what an app gets
//! (`limits::WASI_MEMORY_MAX`). Hand-assembled WASI programs
//! (`wasm_threads_modules`) reach Messenger's buffers through the native
//! `lazyos.syscall`; a status of 0 is every check in the program held.
//! Correctness: copies interleaved with the program's own growth, never
//! overlapping it, the rest of a grown page reused; a copy a thread writes
//! while the creator stays parked, and a peer's answer it reads; a copy
//! that waits for a thread the timer took in its code; the
//! memory's maximum (the cap, a copy refused at it, an initial memory past
//! it); the load charges the initial memory, not the maximum, and a copy
//! charges its pages on top, given back at the reap. Stress: a soak of grow, create and
//! close with the buffers, copies, spares and memory charge flat after it.

use alloc::vec::Vec;

use super::wasm_modules::{CLOCK, SBRK};
use super::wasm_shared_modules as native;
use super::wasm_threads_modules::*;
use super::wasm_wasi::{parent, passed, run, ARGS, ENV};
use super::*;
use crate::ipc::handles::{self, HandleKind};
use crate::ipc::shared;
use crate::task;

pub const CASES: &[(&str, Test)] = &[
    ("wasm_wasi_copy_at_the_end", at_the_end),
    ("wasm_wasi_copy_across_threads", across_threads),
    ("wasm_wasi_copy_memory_cap", memory_cap),
    ("wasm_wasi_copy_charged", copy_charged),
    ("wasm_wasi_copy_waits_for_a_taken_thread", taken_thread),
    ("wasm_wasi_copy_soak", soak),
];

/// Messenger's syscall and its buffer ops (`lazyos_sys::msg::op`), and the
/// fields of `MsgArgs` and `MsgResult` the modules use.
const MESSENGER: u64 = 5;
const BUFFER_CREATE: i64 = 22;
const BUFFER_CLOSE: i64 = 24;
const ARG_HANDLE: u8 = 0;
const ARG_SIZE: u8 = 24;
const RESULT_VALUE: u8 = 8;
const RESULT_AUX: u8 = 16;

/// The modules' words: Messenger's arguments and result, then 64-bit
/// slots for addresses and handles.
const MSG_ARGS: i32 = 0x2000;
const MSG_RESULT: i32 = 0x3000;
pub(super) const VA_AT: i32 = 0x3100;
const VA2_AT: i32 = 0x3108;
const VA3_AT: i32 = 0x3110;
pub(super) const H1_AT: i32 = 0x3118;
const H2_AT: i32 = 0x3120;
const H3_AT: i32 = 0x3128;
const DEADLINE_AT: i32 = 0x3130;

/// The thread's word and the peer's answer; ticks the thread waits for it.
const MINE: i64 = 0x5eed_c0de_0101;
const ANSWER: i64 = 0x5eed_c0de_0102;
const PATIENCE: i64 = 1_000;
const PAGE: i64 = 65_536;

/// Create a `size`-byte buffer, its address at `va` and handle at
/// `handle`; the program ends with `code` when refused.
pub(super) fn create(a: &mut Asm, size: i64, va: i32, handle: i32, code: i32) {
    a.i32(MSG_ARGS).i64(size).op(&[0x37, 3, ARG_SIZE]);
    messenger(a, BUFFER_CREATE, code);
    a.i32(va)
        .i32(MSG_RESULT)
        .op(&[0x29, 3, RESULT_AUX, 0x37, 3, 0]);
    a.i32(handle)
        .i32(MSG_RESULT)
        .op(&[0x29, 3, RESULT_VALUE, 0x37, 3, 0]);
}

/// Close the buffer whose handle is at `handle`.
fn close(a: &mut Asm, handle: i32, code: i32) {
    a.i32(MSG_ARGS).load64(handle).op(&[0x37, 3, ARG_HANDLE]);
    messenger(a, BUFFER_CLOSE, code);
}

/// Messenger op `op` on the modules' words; the program ends with `code`
/// unless it answered 0.
fn messenger(a: &mut Asm, op: i64, code: i32) {
    a.syscall(MESSENGER, &[op, MSG_ARGS.into(), MSG_RESULT.into()]);
    a.i64(0).op(&[0x52]).exit_if(code); // i64.ne
}

/// `memory.grow` by `pages`, the old size in pages into `local`; the
/// program ends with `code` when it failed.
fn grow(a: &mut Asm, pages: i32, local: u8, code: i32) {
    a.i32(pages)
        .op(&[0x40, 0])
        .tee(local)
        .i32(-1)
        .op(&[0x46])
        .exit_if(code);
}

/// Push `pages` (an `i32` local) in bytes, as an `i64`.
fn bytes_of(a: &mut Asm, local: u8) {
    a.get(local).op(&[0xad]).i64(PAGE).op(&[0x7e]); // extend_u, mul
}

/// A copy, then the program's own growth, then copies in the rest of the
/// copy's page and in that page again once both closed.
fn at_the_end_module() -> Vec<u8> {
    let mut a = Asm::default();
    grow(&mut a, 1, 0, 30);
    create(&mut a, 4096, VA_AT, H1_AT, 31);
    // The copy starts past the page the program grew (its old end + 1).
    a.load64(VA_AT).get(0).i32(1).op(&[0x6a]);
    a.op(&[0xad]).i64(PAGE).op(&[0x7e, 0x54]).exit_if(20); // lt_u
                                                           // The program's next growth starts past the copy's whole page.
    grow(&mut a, 1, 1, 32);
    bytes_of(&mut a, 1);
    a.load64(VA_AT).i64(PAGE).op(&[0x7c, 0x54]).exit_if(21);
    // The rest of that page is the next copy's.
    create(&mut a, 4096, VA2_AT, H2_AT, 33);
    a.load64(VA2_AT).load64(VA_AT).i64(4096).op(&[0x7c, 0x52]);
    a.exit_if(22);
    // Each copy keeps what is written in it.
    for (at, value) in [(VA_AT, MINE), (VA2_AT, ANSWER)] {
        a.load64(at).op(&[0xa7]).i64(value).op(&[0x37, 3, 0]);
    }
    for (at, value) in [(VA_AT, MINE), (VA2_AT, ANSWER)] {
        a.load64(at).op(&[0xa7, 0x29, 3, 0]).i64(value).op(&[0x52]);
        a.exit_if(23);
    }
    // Both closed, their page is one spare again: 8 KiB fits at the first.
    close(&mut a, H1_AT, 34);
    close(&mut a, H2_AT, 35);
    create(&mut a, 8192, VA3_AT, H3_AT, 36);
    a.load64(VA3_AT).load64(VA_AT).op(&[0x52]).exit_if(25);
    a.i32(0).call(EXIT);
    module(&a, &Asm::default())
}

/// What a case must give back: buffers, mappings, copies and spares, and
/// the suite uid's memory charge.
fn held() -> (u64, u64, (usize, usize), u64) {
    let stats = shared::stats();
    let uid = crate::ipc::credentials::of(task::current()).uid;
    let memory = crate::quota::usage(uid, crate::quota::Resource::UserMemory);
    (stats.buffers, stats.mappings, shared::copy_counts(), memory)
}

/// Run `bytes` and require status 0 and nothing held after it.
fn ok_and_flat(what: &str, bytes: &[u8]) -> Result<(), String> {
    task::reclaim_pending();
    let before = held();
    passed(what, run(bytes, &ARGS, &ENV, &[])?)?;
    task::reclaim_pending();
    let after = held();
    check!(after == before, "{what}: held {before:?}, then {after:?}");
    Ok(())
}

fn at_the_end() -> Result<(), String> {
    parent();
    ok_and_flat("at the end", &at_the_end_module())
}

/// `_start` creates a buffer and parks for good; its thread writes
/// [`MINE`] in it, then waits (a `CLOCK` call at a time) for a peer's
/// [`ANSWER`] in its second word and ends the program with 0 (3 when it
/// never came).
fn across_module() -> Vec<u8> {
    let mut start = Asm::default();
    create(&mut start, 4096, VA_AT, H1_AT, 31);
    start.spawn(
        |a| {
            a.i32(0);
        },
        1,
    );
    start.i32(WORD).i32(0).i64(-1).wait32(0).op(&[0x1a, 0x00]);
    let mut thread = Asm::default();
    thread.load64(VA_AT).op(&[0xa7]).i64(MINE).op(&[0x37, 3, 0]);
    thread.i32(DEADLINE_AT).syscall(CLOCK, &[]).i64(PATIENCE);
    thread.op(&[0x7c, 0x37, 3, 0]);
    thread.op(&[0x02, 0x40, 0x03, 0x40]);
    thread.load64(VA_AT).op(&[0xa7, 0x29, 3, 8]).i64(ANSWER);
    thread.op(&[0x51, 0x0d, 1]); // i64.eq; br_if out
    thread
        .syscall(CLOCK, &[])
        .load64(DEADLINE_AT)
        .op(&[0x56])
        .exit_if(3);
    thread.op(&[0x0c, 0, 0x0b, 0x0b]);
    thread.i32(0).call(EXIT);
    module(&start, &thread)
}

/// A copy the creator maps and a thread uses: the thread's write reaches
/// the buffer at the thread's own handoffs (the creator never runs again),
/// and a peer's answer reaches the thread. Copies are counted per program
/// memory, not per task.
fn across_threads() -> Result<(), String> {
    parent();
    task::reclaim_pending();
    let before = held();
    let child = task::spawn_linux_child_env("wasicopy", &across_module(), &ARGS, &ENV)
        .map_err(|error| format!("spawn: {error}"))?;
    let mut object = None;
    let written = wait_for(2_000, || {
        object = handles::get_for_task(child, 0)
            .ok()
            .filter(|entry| entry.kind == HandleKind::Buffer)
            .map(|entry| entry.object_id);
        object.and_then(|id| shared::harness::word(id, 0)) == Some(MINE as u64)
    });
    check!(written, "the thread's word never reached the buffer");
    let object = object.ok_or("no buffer")?;
    let reader = crate::arch::irq::without(|| {
        let reader = task::spawn_child("wasicprd", &native::reader(0, MINE, ANSWER)[..])?;
        shared::harness::give(object, reader)
            .map(|_| reader)
            .map_err(|error| String::from(error.message()))
    })?;
    // The thread ends the program with 0 only once the peer's answer
    // reached it, which the peer writes only after it read the thread's
    // word: that status is the whole exchange.
    let ended = reap(child, "the program")?;
    check!(
        ended == 0,
        "the thread never saw the peer's answer: {ended}"
    );
    // The peer, a child of the suite's task (slot 0, which counts as
    // parentless), may be reclaimed at any task's next call before this
    // reaps it: wait until it is gone either way.
    let gone = wait_for(2_000, || {
        task::reap_child_slot(reader).is_some() || !task::is_child(reader)
    });
    check!(gone, "the peer ({reader}) never ended");
    task::reclaim_pending();
    let after = held();
    check!(after == before, "held {before:?}, then {after:?}");
    Ok(())
}

/// Iterations of the thread's spin: far past a tick and the timer's grace,
/// so the timer takes it in its code.
const SPIN: i32 = 60_000_000;

/// `_start` starts a thread and spins in its own code until the thread is
/// past its notify; the thread
/// spins in its own code (taken by the timer, its Worker running on),
/// then sets [`WORD`] and calls `sched_yield`. `_start`, given the CPU
/// once the thread was taken, creates a buffer: the copy must wait until
/// the thread is back in the kernel, so the word is set by then (40
/// otherwise).
fn taken_module() -> Vec<u8> {
    let mut start = Asm::default();
    start.spawn(
        |a| {
            a.i32(0);
        },
        1,
    );
    // Spin in this thread's own code until the thread is past its notify
    // (a wait in the kernel could be handed the CPU by that notify, the
    // thread then parked in the kernel, which is safe beside a copy, so the
    // copy would not wait): the timer takes this thread, the thread runs
    // into its spin, and the timer takes it there.
    start.op(&[0x02, 0x40, 0x03, 0x40]); // block, loop
    start.load(STARTED).i32(2).op(&[0x46, 0x0d, 1, 0x0c, 0]); // i32.eq; br_if out; br loop
    start.op(&[0x0b, 0x0b]);
    create(&mut start, 4096, VA_AT, H1_AT, 31);
    start.load(WORD).i32(1).op(&[0x47]).exit_if(40); // i32.ne
    start.i32(0).call(EXIT);
    let mut thread = Asm::default();
    thread.add(STARTED, |a| {
        a.i32(1);
    });
    thread.notify(STARTED, 1);
    thread.add(STARTED, |a| {
        a.i32(1);
    });
    thread.repeat(2, SPIN, |_| {});
    thread.store_with(WORD, |a| {
        a.i32(1);
    });
    thread.call(YIELD).op(&[0x1a]);
    module(&start, &thread)
}

/// A copy is not placed while a thread of its program runs its code off
/// the CPU (`arch::wasm::preempt::settle`): that thread could write the
/// copy beside its pushes and pulls. The timer must have taken the thread.
fn taken_thread() -> Result<(), String> {
    parent();
    let takes = crate::arch::preempt_takes();
    ok_and_flat("taken thread", &taken_module())?;
    let taken = crate::arch::preempt_takes() - takes;
    check!(taken > 0, "the timer never took the spinning thread");
    Ok(())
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

/// Wait for program `child` (`what`) to end and reap it: its status.
fn reap(child: usize, what: &str) -> Result<u64, String> {
    let mut status = None;
    wait_for(4_000, || {
        status = task::reap_child_slot(child);
        status.is_some()
    });
    status.ok_or_else(|| format!("{what} ({child}) never ended"))
}

/// The memory's maximum: a module declaring 1 GiB gets the cap (one page
/// past it is refused, the program's own growth); one declaring 24 pages
/// grows to them, after which a copy is refused cleanly and the program
/// goes on; and one whose initial memory is past the cap is not started.
fn memory_cap() -> Result<(), String> {
    parent();
    let cap = (crate::limits::WASI_MEMORY_MAX / wasmprog::PAGE_BYTES) as i32;
    let mut past = Asm::default();
    past.i32(cap - 17 + 1)
        .op(&[0x40, 0])
        .i32(-1)
        .op(&[0x47])
        .exit_if(40);
    past.i32(0).call(EXIT);
    ok_and_flat(
        "past the cap",
        &module_sized(&past, &Asm::default(), 17, 16_384),
    )?;
    let mut full = Asm::default();
    grow(&mut full, 24 - 17, 0, 41);
    full.i32(MSG_ARGS).i64(4096).op(&[0x37, 3, ARG_SIZE]);
    full.syscall(
        MESSENGER,
        &[BUFFER_CREATE, MSG_ARGS.into(), MSG_RESULT.into()],
    );
    full.op(&[0x50]).exit_if(42); // i64.eqz: it was not refused
    full.i32(0).call(EXIT);
    ok_and_flat(
        "a copy at the maximum",
        &module_sized(&full, &Asm::default(), 17, 24),
    )?;
    let big = module_sized(&Asm::default(), &Asm::default(), cap as u32 + 1, 16_384);
    let refused = task::spawn_linux_child_env("wasicap", &big, &ARGS, &ENV);
    check!(refused.is_err(), "a memory past the cap was started");
    Ok(())
}

/// `_start` checks its native break (it starts where its 17 initial
/// pages end, and `sbrk` may not move it: the libc grows the memory
/// itself), maps a 64 KiB copy (a page appended to its memory), then
/// parks for good.
fn reserve_module() -> Vec<u8> {
    let mut a = Asm::default();
    a.syscall(SBRK, &[0]).i64(17 * PAGE).op(&[0x52]).exit_if(32); // i64.ne
    a.syscall(SBRK, &[4096]).i64(-1).op(&[0x52]).exit_if(33);
    create(&mut a, PAGE, VA_AT, H1_AT, 31);
    a.i32(WORD).i32(0).i64(-1).wait32(0).op(&[0x1a]);
    a.i32(0).call(EXIT);
    module(&a, &Asm::default())
}

/// The loader charges a WASI program's initial memory, not its maximum; a
/// copy appended at the memory's end is charged its page on top (one rule
/// for all growth, `arch::wasm::aspace::append_private`, the program's
/// own `memory.grow` included), and all of it comes back. Its native
/// break starts past its initial memory, and its `sbrk` is refused.
fn copy_charged() -> Result<(), String> {
    parent();
    task::reclaim_pending();
    let before = held();
    let uid = crate::ipc::credentials::of(task::current()).uid;
    let memory = || crate::quota::usage(uid, crate::quota::Resource::UserMemory);
    let child = task::spawn_linux_child_env("wasicres", &reserve_module(), &ARGS, &ENV)
        .map_err(|error| format!("spawn: {error}"))?;
    let guard = super::wasm_common::Child::new(child);
    let loaded = memory();
    let reserved = loaded - before.3;
    // `module` starts at 17 pages and declares 32: the 17 charged, with
    // the module (a few KiB).
    check!(
        reserved > 17 * PAGE as u64 && reserved < 18 * PAGE as u64,
        "the load charged {reserved} bytes, not the 17 initial pages"
    );
    let copied = wait_for(2_000, || {
        handles::get_for_task(child, 0).is_ok_and(|entry| entry.kind == HandleKind::Buffer)
            && shared::copy_counts().0 > before.2 .0
    });
    check!(
        copied,
        "the program never mapped its copy (ended: {:?})",
        task::reap_child_slot(child)
    );
    let after = memory();
    check!(
        after == loaded + PAGE as u64,
        "the appended copy moved the charge from {loaded} to {after}, not by its page"
    );
    drop(guard);
    task::reclaim_pending();
    let end = held();
    check!(end == before, "held {before:?}, then {end:?}");
    Ok(())
}

/// Rounds of the soak, and copies each round creates and closes.
const ROUNDS: usize = 30;
const COPIES: i32 = 24;

/// `_start` grows its memory a page, then creates and closes buffers of
/// 4 to 96 KiB `COPIES` times, every third left open until the end.
fn soak_module() -> Vec<u8> {
    let mut a = Asm::default();
    a.repeat(0, COPIES, |a| {
        grow(a, 1, 1, 30);
        // 4 KiB times (i % 24 + 1).
        a.i32(MSG_ARGS)
            .get(0)
            .i32(24)
            .op(&[0x70])
            .i32(1)
            .op(&[0x6a]);
        a.i32(4096).op(&[0x6c, 0xad, 0x37, 3, ARG_SIZE]);
        messenger(a, BUFFER_CREATE, 31);
        a.i32(H1_AT)
            .i32(MSG_RESULT)
            .op(&[0x29, 3, RESULT_VALUE, 0x37, 3, 0]);
        // Write the last word of the copy: it is all inside the memory.
        a.i32(MSG_RESULT).op(&[0x29, 3, RESULT_AUX, 0xa7]);
        a.get(0)
            .i32(24)
            .op(&[0x70])
            .i32(1)
            .op(&[0x6a])
            .i32(4096)
            .op(&[0x6c, 0x6a]);
        a.i32(8).op(&[0x6b]).i64(MINE).op(&[0x37, 3, 0]);
        a.get(0).i32(3).op(&[0x70, 0x04, 0x40]);
        close(a, H1_AT, 32);
        a.op(&[0x0b]);
    });
    a.i32(0).call(EXIT);
    module_sized(&a, &Asm::default(), 17, 4096)
}

/// The soak: a program per round, its copies interleaved with its growth;
/// the buffers, copies, spares and memory charge are flat after all.
fn soak() -> Result<(), String> {
    parent();
    let bytes = soak_module();
    passed("warm-up", run(&bytes, &ARGS, &ENV, &[])?)?;
    task::reclaim_pending();
    let before = held();
    let started = crate::arch::time::monotonic_ns();
    for round in 0..ROUNDS {
        passed("soak", run(&bytes, &ARGS, &ENV, &[])?)
            .map_err(|error| format!("round {round}: {error}"))?;
    }
    let each = (crate::arch::time::monotonic_ns() - started) / ROUNDS as u64;
    crate::trace::test!("wasm_wasi_copy_soak:INFO:us_per_program={}", each / 1000);
    task::reclaim_pending();
    let after = held();
    check!(after == before, "held {before:?}, then {after:?}");
    Ok(())
}
