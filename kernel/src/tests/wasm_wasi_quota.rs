//! What a WASI program's memory charges its uid (the merge of WA4b with
//! the architecture review): the loader routed its `memory.grow` to the
//! kernel, so the load charges the memory's initial size and each growth
//! is charged when it happens, never the declared maximum. Correctness:
//! six programs of one uid, each declaring 256 MiB but using a few, all
//! start under a quota that could not hold one maximum, and are charged
//! what they use; a growth past the quota is refused (`memory.grow`
//! answers -1) and the program goes on; a thread grows beside a `_start`
//! that holds a copy, each page charged. Stress: rounds of each, the
//! charge back to where it was after every one.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::wasm_common::{parent, reap_status, wait_for, Child};
use super::wasm_threads_modules::*;
use super::wasm_wasi::{ARGS, ENV};
use super::wasm_wasi_copies::{create, H1_AT, VA_AT};
use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::quota::{self, Resource};
use crate::task;

pub const CASES: &[(&str, Test)] = &[
    ("wasm_wasi_quota_six_programs_start", six_programs_start),
    ("wasm_wasi_quota_growth_refused", growth_refused),
    ("wasm_wasi_quota_thread_grows", thread_grows),
];

/// A uid of these cases' own, so its quota shows only their programs.
const UID: u32 = 0x5a5d;
/// A WebAssembly page.
const PAGE: u64 = 64 << 10;
/// The programs' initial memory, the pages each grows, and what each
/// declares (16 384 pages, 1 GiB, capped to 256 MiB).
const INITIAL: u32 = 17;
const GROWN: i32 = 48;
const DECLARED: u32 = 16_384;
/// The programs started at once, and the soak's rounds of them.
const PROGRAMS: usize = 6;
const ROUNDS: usize = 4;
/// The uid's limit: under one capped maximum, room for six programs.
const LIMIT: u64 = 64 << 20;

/// The suite's task as [`UID`] with its limit set to `limit` while it
/// lives (what it spawns loads under that uid); root and the old limit put
/// back however the case returns.
struct AsUid {
    limit: u64,
}

impl AsUid {
    fn new(limit: u64) -> AsUid {
        parent();
        let old = quota::limit(UID, Resource::UserMemory);
        quota::set_limit(UID, Resource::UserMemory, limit);
        credentials::set(task::current(), Cred::new(UID, UID, 0, 0, 0));
        AsUid { limit: old }
    }
}

impl Drop for AsUid {
    fn drop(&mut self) {
        credentials::set(task::current(), Cred::ROOT);
        quota::set_limit(UID, Resource::UserMemory, self.limit);
    }
}

fn usage() -> u64 {
    quota::usage(UID, Resource::UserMemory)
}

/// `_start` grows its memory by [`GROWN`] pages (ending with 40 when that
/// was refused), then parks for good.
fn grower() -> Vec<u8> {
    let mut a = Asm::default();
    a.i32(GROWN).op(&[0x40, 0]).i32(-1).op(&[0x46]).exit_if(40); // i32.eq
    a.i32(WORD).i32(0).i64(-1).wait32(0).op(&[0x1a]);
    a.i32(0).call(EXIT);
    module_sized(&a, &Asm::default(), INITIAL, DECLARED)
}

/// `_start` grows its memory by [`GROWN`] pages, which must be refused
/// (41 when it was not), then by one, which must start where its initial
/// memory ends (42 otherwise: the refused growth added nothing), and ends
/// with 0.
fn refused_grower() -> Vec<u8> {
    let mut a = Asm::default();
    a.i32(GROWN).op(&[0x40, 0]).i32(-1).op(&[0x47]).exit_if(41); // i32.ne
    a.i32(1)
        .op(&[0x40, 0])
        .i32(INITIAL as i32)
        .op(&[0x47])
        .exit_if(42);
    a.i32(0).call(EXIT);
    module_sized(&a, &Asm::default(), INITIAL, DECLARED)
}

/// Start `count` copies of `module` under [`UID`]: their guards.
fn start(module: &[u8], count: usize) -> Result<Vec<Child>, String> {
    let mut children = Vec::new();
    for at in 0..count {
        let child = task::spawn_linux_child_env("wasiquota", module, &ARGS, &ENV)
            .map_err(|error| format!("program {at} of {count} was refused: {error}"))?;
        children.push(Child::new(child));
    }
    Ok(children)
}

/// Six programs each declaring 256 MiB (1 GiB, capped) and growing 3 MiB
/// start under a 64 MiB limit, the load charging their initial memory and
/// module only, then each growth as it happens; all of it comes back.
fn six_programs_start() -> Result<(), String> {
    let module = grower();
    for round in 0..ROUNDS {
        let as_uid = AsUid::new(LIMIT);
        let before = usage();
        let children =
            start(&module, PROGRAMS).map_err(|error| format!("round {round}: {error}"))?;
        let loaded = usage() - before;
        // The loader charged each its 17 pages and its module, not 256 MiB.
        let each = loaded / PROGRAMS as u64;
        check!(
            loaded.is_multiple_of(PROGRAMS as u64)
                && each > u64::from(INITIAL) * PAGE
                && each < u64::from(INITIAL) * PAGE + PAGE,
            "round {round}: the six loads charged {loaded} bytes"
        );
        let want = loaded + PROGRAMS as u64 * GROWN as u64 * PAGE;
        let grown = wait_for(4_000, || usage() - before == want);
        check!(
            grown,
            "round {round}: the six grew to a charge of {}, not {want}",
            usage() - before
        );
        drop(children);
        drop(as_uid);
        task::reclaim_pending();
        check!(
            usage() == before,
            "round {round}: the reaps left {} bytes charged",
            usage().saturating_sub(before)
        );
    }
    Ok(())
}

/// A growth past the uid's quota answers -1 and charges nothing; the
/// program goes on, and its next growth that fits starts where its memory
/// ended. Everything comes back at the reap.
fn growth_refused() -> Result<(), String> {
    let module = refused_grower();
    for round in 0..ROUNDS {
        let as_uid = AsUid::new(LIMIT);
        let before = usage();
        let child = start(&module, 1)?.remove(0);
        // Room for 16 pages past the load, not 48: set before the program
        // first runs (the suite's task holds the CPU until it sleeps).
        let loaded = usage();
        quota::set_limit(UID, Resource::UserMemory, loaded + 16 * PAGE);
        let status = reap_status(child.reaped(), "refused grower")?;
        drop(as_uid);
        task::reclaim_pending();
        check!(
            status == 0,
            "round {round}: the refused growth: status {status}"
        );
        check!(usage() == before, "round {round}: the reap left a charge");
    }
    Ok(())
}

/// Pages the thread of [`thread_grower`] grows, one at a time.
const THREAD_GROWS: i32 = 8;

/// `_start` maps a 4 KiB copy (a page appended to its memory) and starts a
/// thread, then waits for its [`FIN`] and parks for good; the thread grows
/// the memory a page [`THREAD_GROWS`] times (ending the program with 50
/// when one was refused), then sets [`FIN`].
fn thread_grower() -> Vec<u8> {
    let mut a = Asm::default();
    create(&mut a, 4096, VA_AT, H1_AT, 31);
    a.spawn(
        |a| {
            a.i32(0);
        },
        1,
    );
    a.wait_for(FIN, 0, |a| {
        a.i32(1);
    });
    a.i32(WORD).i32(0).i64(-1).wait32(0).op(&[0x1a]);
    a.i32(0).call(EXIT);
    let mut thread = Asm::default();
    thread.repeat(2, THREAD_GROWS, |a| {
        a.i32(1).op(&[0x40, 0]).i32(-1).op(&[0x46]).exit_if(50);
    });
    thread.store_with(FIN, |a| {
        a.i32(1);
    });
    thread.notify(FIN, 1);
    module_sized(&a, &thread, INITIAL, DECLARED)
}

/// A thread's growth is charged as `_start`'s is, beside a copy `_start`
/// holds: the copy's page and the thread's eight, each before the memory
/// grows; all of it comes back at the reap, round after round.
fn thread_grows() -> Result<(), String> {
    let module = thread_grower();
    for round in 0..ROUNDS {
        let as_uid = AsUid::new(LIMIT);
        let before = usage();
        let children = start(&module, 1)?;
        let loaded = usage();
        let want = loaded + (1 + THREAD_GROWS as u64) * PAGE;
        let grown = wait_for(4_000, || usage() == want);
        check!(
            grown,
            "round {round}: charged {} past the load, not the copy's page and {THREAD_GROWS} grown",
            usage() - loaded
        );
        drop(children);
        drop(as_uid);
        task::reclaim_pending();
        check!(
            usage() == before,
            "round {round}: the reap left {} bytes charged",
            usage().saturating_sub(before)
        );
    }
    Ok(())
}
