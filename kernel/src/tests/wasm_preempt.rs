//! The deadline timer on WebAssembly (stage WA2c, docs/arch-abstraction-plan.md
//! 5.2, `arch::wasm::preempt`): a program that runs its own code and makes
//! no call loses the CPU at the tick, and other tasks run. Three programs
//! spin, one never calling the kernel and two calling it between spins
//! (so they enter the gate after losing the CPU; the short one is still
//! calling when it is reaped, before the host ends its Worker), while the
//! suite's task sleeps a tick at a time; then all are killed and reaped,
//! and their Workers let go. The soak repeats it with slots, kernel stacks and
//! quota checked flat.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::wasm_common::{parent, reap, reap_status, Child, OverrunLimit, KILLED, TRAPPED};
use super::wasm_modules::{module, sleb, wasi_module, CLOCK};
use super::*;
use crate::task::{self, signal, TaskState};

pub const CASES: &[(&str, Test)] = &[
    ("wasm_preempt_spinning_programs", spinning_programs),
    ("wasm_preempt_taken_program_ends", taken_program_ends),
    ("wasm_preempt_soak", soak),
    ("wasm_preempt_pinned_program_waits", pinned_program_waits),
    (
        "wasm_preempt_uncompiled_program_refused",
        uncompiled_program_refused,
    ),
    ("wasm_preempt_wasi_spinner_taken", wasi_spinner_taken),
];

/// Ticks the suite's task sleeps, one at a time, while the programs spin.
const NAPS: u64 = 40;
/// Rounds of the soak, and the naps of each.
const ROUNDS: usize = 12;
const SOAK_NAPS: u64 = 6;
/// Iterations of the calling spinners between their calls: tens of
/// milliseconds (past a tick, so it is taken mid-spin), and about one.
const SPIN: i64 = 40_000_000;
const SHORT_SPIN: i64 = 1_000_000;
/// Steps of the programs that spin, then end: some hundreds of
/// milliseconds, so the timer takes them first.
const LONG_SPIN: i64 = 300_000_000;

/// `loop br 0 end`: runs its code for good.
fn spinner() -> Vec<u8> {
    module(&[1], &[alloc::vec![0x03, 0x40, 0x0c, 0x00, 0x0b]])
}

/// For good: count the word at 0x100 down from `spin`, then call `CLOCK`.
fn calling_spinner(spin: i64) -> Vec<u8> {
    let mut body = Vec::new();
    let i32c = |value: i64, body: &mut Vec<u8>| {
        body.push(0x41);
        sleb(value, body);
    };
    let i64c = |value: i64, body: &mut Vec<u8>| {
        body.push(0x42);
        sleb(value, body);
    };
    body.extend_from_slice(&[0x03, 0x40]); // loop (outer)
    i32c(0x100, &mut body);
    i64c(spin, &mut body);
    body.extend_from_slice(&[0x37, 0x03, 0x00]); // i64.store
    body.extend_from_slice(&[0x03, 0x40]); // loop (inner)
    i32c(0x100, &mut body);
    i32c(0x100, &mut body);
    body.extend_from_slice(&[0x29, 0x03, 0x00]); // i64.load
    i64c(1, &mut body);
    body.push(0x7d); // i64.sub
    body.extend_from_slice(&[0x37, 0x03, 0x00]); // i64.store
    i32c(0x100, &mut body);
    body.extend_from_slice(&[0x29, 0x03, 0x00]); // i64.load
    i64c(0, &mut body);
    body.push(0x52); // i64.ne
    body.extend_from_slice(&[0x0d, 0x00, 0x0b]); // br_if 0, end (inner)
    i64c(CLOCK as i64, &mut body);
    for _ in 0..6 {
        i64c(0, &mut body);
    }
    body.extend_from_slice(&[0x10, 0x00, 0x1a]); // call syscall, drop
    body.extend_from_slice(&[0x0c, 0x00, 0x0b]); // br 0, end (outer)
    module(&[1], &[body])
}

/// Count the word at 0x100 down from `spin` with no call, then return
/// from `_start`, or trap (`unreachable`).
fn spin_then(spin: i64, trap: bool) -> Vec<u8> {
    let mut body = Vec::new();
    body.push(0x41);
    sleb(0x100, &mut body);
    body.push(0x42);
    sleb(spin, &mut body);
    body.extend_from_slice(&[0x37, 0x03, 0x00]); // i64.store
    body.extend_from_slice(&[0x03, 0x40]); // loop
    for _ in 0..2 {
        body.push(0x41);
        sleb(0x100, &mut body);
    }
    body.extend_from_slice(&[0x29, 0x03, 0x00, 0x42, 0x01, 0x7d]); // load, 1, sub
    body.extend_from_slice(&[0x37, 0x03, 0x00]); // i64.store
    body.push(0x41);
    sleb(0x100, &mut body);
    body.extend_from_slice(&[0x29, 0x03, 0x00, 0x42, 0x00, 0x52]); // load, 0, ne
    body.extend_from_slice(&[0x0d, 0x00, 0x0b]); // br_if 0, end
    if trap {
        body.push(0x00); // unreachable
    }
    module(&[1], &[body])
}

/// Start the spinners, sleep `naps` ticks one at a time, then kill and
/// reap them: the takes the timer made meanwhile.
fn round(naps: u64) -> Result<u64, String> {
    let takes = crate::arch::preempt_takes();
    let quiet = task::spawn_child("wasmspin", &spinner()[..]).map_err(String::from)?;
    let calling =
        task::spawn_child("wasmspnc", &calling_spinner(SPIN)[..]).map_err(String::from)?;
    let often =
        task::spawn_child("wasmspno", &calling_spinner(SHORT_SPIN)[..]).map_err(String::from)?;
    // Every nap ends only if the programs lose the CPU: none of them gives
    // it up by itself in the time it takes.
    let start = crate::arch::time::monotonic_ns();
    for _ in 0..naps {
        task::wait_sleep(task::ticks() + 1);
    }
    let slept = crate::arch::time::monotonic_ns() - start;
    for child in [quiet, calling, often] {
        check!(
            task::harness::state(child).is_some_and(|state| state != TaskState::Done),
            "spinner {child} ended by itself"
        );
    }
    for child in [quiet, calling, often] {
        signal::send_to_slot(
            task::KERNEL_TASK,
            child,
            signal::SIGKILL,
            signal::SigInfo::kernel(),
        )
        .map_err(|error| format!("kill {child}: {error:?}"))?;
    }
    for child in [quiet, calling, often] {
        let status = reap(child)?;
        check!(
            status.is_none_or(|status| status == KILLED),
            "spinner {child} ended with {status:?}"
        );
        check!(
            !crate::arch::exec::worker_held(child),
            "the reap left spinner {child}'s Worker held"
        );
    }
    let taken = crate::arch::preempt_takes() - takes;
    // A nap ends only once the spinner that never calls loses the CPU (the
    // calling ones take most ticks themselves, at their gate exits); the
    // host's sleep may run late, never a whole second a nap.
    check!(taken > 0, "the timer never took the CPU in {naps} naps");
    check!(slept < naps * 1_000_000_000, "{naps} naps took {slept} ns");
    Ok(taken)
}

fn spinning_programs() -> Result<(), String> {
    parent();
    let taken = round(NAPS)?;
    task::reclaim_pending();
    crate::trace::test!("wasm_preempt_spinning_programs:INFO:naps={NAPS} takes={taken}");
    Ok(())
}

/// A program the timer took the CPU from ends by itself: `_start` returns
/// (status 0) or traps (`SIGILL`) after a long spin with no call, so it
/// comes back to the kernel from its code not holding the CPU, and takes
/// it again first.
fn taken_program_ends() -> Result<(), String> {
    parent();
    let takes = crate::arch::preempt_takes();
    let returns =
        task::spawn_child("wasmspnr", &spin_then(LONG_SPIN, false)[..]).map_err(String::from)?;
    let traps =
        task::spawn_child("wasmspnt", &spin_then(LONG_SPIN, true)[..]).map_err(String::from)?;
    for (child, want) in [(returns, 0), (traps, TRAPPED)] {
        let status = reap(child)?;
        check!(
            status == Some(want),
            "program {child} ended with {status:?}, not {want}"
        );
        check!(
            !crate::arch::exec::worker_held(child),
            "the reap left program {child}'s Worker held"
        );
    }
    let taken = crate::arch::preempt_takes() - takes;
    check!(
        taken > 0,
        "the timer never took the CPU from either program"
    );
    crate::trace::test!("wasm_preempt_taken_program_ends:INFO:takes={taken}");
    Ok(())
}

fn soak() -> Result<(), String> {
    parent();
    let uid = crate::ipc::credentials::of(task::current()).uid;
    let memory = || crate::quota::usage(uid, crate::quota::Resource::UserMemory);
    let kernel = || crate::quota::usage(uid, crate::quota::Resource::KernelMemory);
    // One round first: the pool's Workers are up after it.
    round(SOAK_NAPS)?;
    task::reclaim_pending();
    let start = (
        task::free_slots(),
        task::diag::live_kstacks(),
        memory(),
        kernel(),
    );
    let mut taken = 0;
    for _ in 0..ROUNDS {
        taken += round(SOAK_NAPS)?;
    }
    task::reclaim_pending();
    let end = (
        task::free_slots(),
        task::diag::live_kstacks(),
        memory(),
        kernel(),
    );
    check!(
        end == start,
        "slots, stacks, memory, kernel memory: {start:?} became {end:?}"
    );
    crate::trace::test!("wasm_preempt_soak:INFO:rounds={ROUNDS} takes={taken}");
    Ok(())
}

/// A program spins, and the timer takes it. Then it makes a buffer, so that
/// it holds a copy, and spins on: from there the timer never takes it, and
/// does not look again on a period while it spins (it waits for the program's
/// next return to its code). A look per period would be about one per 10 ms
/// of the spin.
fn pinned_program_waits() -> Result<(), String> {
    parent();
    // Its spin is a fixed count (some hundreds of milliseconds here): a
    // slow host must not reach the overrun limit, which is not this case's.
    let _limit = OverrunLimit::set(100 * crate::arch::PREEMPT_OVERRUN_PERIODS);
    let before = crate::arch::preempt_takes();
    let module = super::wasm_shared_modules::pinned_spinner(LONG_SPIN, 3 * LONG_SPIN);
    let child = task::spawn_child("wasmpin", &module[..]).map_err(String::from)?;
    let status = reap(child)?;
    let (steps, takes, start) = crate::ipc::shared::copy_made::last();
    let elapsed_ms = (crate::arch::time::monotonic_ns() - start) / 1_000_000;
    let steps = crate::arch::preempt_steps() - steps;
    let taken = crate::arch::preempt_takes() - takes;
    task::reclaim_pending();
    check!(
        status.is_none_or(|s| s == 0),
        "the spinner ended with {status:?}"
    );
    check!(
        takes > before,
        "the timer never took it before it held a copy"
    );
    check!(
        taken == 0,
        "the timer took a program that holds a copy {taken} times"
    );
    check!(
        elapsed_ms >= 100,
        "the spin took {elapsed_ms} ms, too short to tell a wait from a poll"
    );
    check!(
        steps <= 8,
        "the timer stepped {steps} times in {elapsed_ms} ms of a spin it may not take"
    );
    crate::trace::test!("wasm_preempt_pinned_program_waits:INFO:steps={steps} ms={elapsed_ms}");
    Ok(())
}

/// What a program that did not compile ends with (`arch::wasm::program`).
const REFUSED: u64 = 128 + 31;

/// A module the loader takes (its sections are in order) whose code the
/// engine refuses: its compile happens in its own time, after the kernel
/// put it in its code (`start_program`), and ends it refused, its Worker
/// back to the CPU's baton and let go at the reap; the suite runs on.
fn uncompiled_program_refused() -> Result<(), String> {
    parent();
    // `_start`'s body is the opcode 0xff, which no engine knows.
    let module = module(&[1], &[alloc::vec![0xff]]);
    let child = task::spawn_child("wasmbad", &module[..]).map_err(String::from)?;
    let status = reap_status(child, "uncompiled program")?;
    task::reclaim_pending();
    check!(
        status == REFUSED,
        "an uncompiled program ended with {status}, not {REFUSED}"
    );
    check!(
        !crate::arch::exec::worker_held(child),
        "the reap left the refused program's Worker held"
    );
    Ok(())
}

/// A WASI program spinning in its own code, with a preopen: the timer
/// takes the CPU from it as from a native one (its memory is its own,
/// shared, and it holds no copy), a kill ends it, the reap lets its
/// Worker go, and its preopen record goes with it.
fn wasi_spinner_taken() -> Result<(), String> {
    parent();
    super::wasm_wasi::with_tmp(|| {
        let records = || {
            (
                crate::process::preopens::live_count(),
                crate::process::linux::wasi::preopens_open(),
            )
        };
        let before = records();
        let takes = crate::arch::preempt_takes();
        let spinner = wasi_module(&[1], &[alloc::vec![0x03, 0x40, 0x0c, 0x00, 0x0b]]);
        let child = task::spawn_linux_child_preopens(
            "wasmwspn",
            &spinner[..],
            &[b"spin"],
            &[],
            b"/tmp\0".to_vec(),
        )
        .map_err(String::from)?;
        let guard = Child::new(child);
        for _ in 0..SOAK_NAPS {
            task::wait_sleep(task::ticks() + 1);
        }
        let alive = task::harness::state(child).is_some_and(|state| state != TaskState::Done);
        signal::send_to_slot(
            task::KERNEL_TASK,
            child,
            signal::SIGKILL,
            signal::SigInfo::kernel(),
        )
        .map_err(|error| format!("kill {child}: {error:?}"))?;
        let status = reap(child)?;
        guard.reaped();
        check!(alive, "the WASI spinner ended by itself");
        check!(
            status.is_none_or(|status| status == KILLED),
            "the WASI spinner ended with {status:?}"
        );
        check!(
            crate::arch::preempt_takes() > takes,
            "the timer never took the CPU from the WASI spinner"
        );
        // The takes ran on the timer's own stack: its canary is whole.
        check!(
            crate::arch::preempt_timer_canary_intact(),
            "the deadline timer's stack canary is gone or was never armed"
        );
        check!(
            !crate::arch::exec::worker_held(child),
            "the reap left the WASI spinner's Worker held"
        );
        task::reclaim_pending();
        check!(
            records() == before,
            "the WASI spinner left its preopen: {before:?} became {:?}",
            records()
        );
        Ok(())
    })
}
