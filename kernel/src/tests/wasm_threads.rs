//! Threads of a WASI program and the waits the loader routes to the
//! kernel (stage WA4b): hand-assembled programs (`wasm_threads_modules`)
//! spawned as Linux-personality children of the suite's task. A status of
//! 0 is every check in the program held; another is the check that did
//! not. Correctness: spawn and join, a contended lock, a ping-pong
//! through one word, every answer of a wait and a notify, the traps they
//! keep, and how a program with threads ends (`proc_exit`, `_start`
//! returning, a trap in a thread). Stress: a soak of all of them, after
//! which the slots, kernel stacks, memory charge and Workers are where
//! they started.

use alloc::format;
use alloc::vec::Vec;

use super::wasm_threads_modules::*;
use super::wasm_wasi::{parent, passed, run, ARGS, ENV};
use super::*;
use crate::task;

pub const CASES: &[(&str, Test)] = &[
    ("wasm_threads_spawn_join", spawn_join),
    ("wasm_threads_contended_lock", contended_lock),
    ("wasm_threads_ping_pong", ping_pong),
    ("wasm_threads_wait_answers", wait_answers),
    ("wasm_threads_wait_traps", wait_traps),
    ("wasm_threads_program_end", program_end),
    ("wasm_threads_soak", soak),
];

/// A trapped program's status: killed by `SIGILL` (`arch/wasm/program.rs`).
const TRAPPED: u64 = 128 + 4;

/// Run `bytes` and require status 0.
fn ok(what: &str, bytes: &[u8]) -> Result<(), String> {
    passed(what, run(bytes, &ARGS, &ENV, &[])?)
}

/// Run `bytes`, require status 0, and require that its waits parked in
/// the kernel: a wait left in the program's code never parks there, so an
/// unrouted program parks none (and still passes, the timer taking the CPU
/// from each spinning wait).
fn ok_in_kernel(what: &str, bytes: &[u8]) -> Result<(), String> {
    let parks = crate::process::linux::wasi::atomic_parks();
    ok(what, bytes)?;
    let parked = crate::process::linux::wasi::atomic_parks() - parks;
    check!(parked > 0, "{what}: no wait parked in the kernel");
    Ok(())
}

/// `_start` spawns `count` threads one after another, each given `n + 1`;
/// each adds its argument to a sum and says it is done; `_start` waits for
/// that before the next, checks the sum and returns (status 0).
fn spawn_join_module(count: i32) -> Vec<u8> {
    let mut start = Asm::default();
    start.repeat(0, count, |a| {
        a.store_with(DONE, |a| {
            a.i32(0);
        });
        a.spawn(
            |a| {
                a.get(0).i32(1).op(&[0x6a]);
            },
            1,
        );
        a.wait_for(DONE, 1, |a| {
            a.i32(1);
        });
    });
    a_sum_is(&mut start, count * (count + 1) / 2);
    let mut thread = Asm::default();
    // A thread id is positive.
    thread.get(0).i32(1).op(&[0x48, 0x04, 0x40, 0x00, 0x0b]);
    thread.add(SUM, |a| {
        a.get(1);
    });
    thread.store_with(DONE, |a| {
        a.i32(1);
    });
    thread.notify(DONE, 1);
    module(&start, &thread)
}

/// The program ends with 2 unless the sum is `want`.
fn a_sum_is(start: &mut Asm, want: i32) {
    start.load(SUM).i32(want).op(&[0x47]).exit_if(2);
}

fn spawn_join() -> Result<(), String> {
    parent();
    ok_in_kernel("spawn/join", &spawn_join_module(20))
}

/// Threads `0..threads` each take a lock `rounds` times, add one to a
/// counter under it, and now and then give the CPU away holding it (the
/// others then wait in the kernel); `_start` waits for all, then checks
/// the counter and exits through `proc_exit(0)`.
fn lock_module(threads: i32, rounds: i32) -> Vec<u8> {
    let mut start = Asm::default();
    start.repeat(0, threads, |a| {
        a.spawn(
            |a| {
                a.get(0);
            },
            1,
        );
    });
    start.wait_for(FIN, 1, |a| {
        a.i32(threads);
    });
    start.i32(COUNT).op(&[0x28, 2, 0]); // i32.load
    start.i32(threads * rounds).op(&[0x47]).exit_if(2);
    start.i32(0).call(EXIT);
    let mut thread = Asm::default();
    thread.repeat(2, rounds, |a| {
        a.lock(LOCK);
        // COUNT += 1, plainly: the lock keeps it whole.
        a.i32(COUNT)
            .i32(COUNT)
            .op(&[0x28, 2, 0])
            .i32(1)
            .op(&[0x6a, 0x36, 2, 0]);
        // Every 16th round: yield holding the lock.
        a.get(2).i32(15).op(&[0x71, 0x45, 0x04, 0x40]);
        a.call(YIELD).op(&[0x1a, 0x0b]);
        a.unlock(LOCK);
    });
    thread.add(FIN, |a| {
        a.i32(1);
    });
    thread.notify(FIN, 1);
    module(&start, &thread)
}

fn contended_lock() -> Result<(), String> {
    parent();
    ok_in_kernel("lock", &lock_module(4, 200))
}

/// `_start` and one thread take turns through one word, `rounds` each:
/// `_start` moves it from `2i` to `2i + 1`, the thread from `2i + 1` to
/// `2i + 2`, each waiting in the kernel for its turn.
fn ping_pong_module(rounds: i32) -> Vec<u8> {
    let turns = |a: &mut Asm, odd: bool| {
        a.repeat(0, rounds, |a| {
            a.wait_for(TURN, 1, |a| {
                a.get(0).i32(1).op(&[0x74]); // i << 1
                if odd {
                    a.i32(1).op(&[0x6a]);
                }
            });
            a.store_with(TURN, |a| {
                a.get(1).i32(1).op(&[0x6a]);
            });
            a.notify(TURN, 1);
        });
    };
    let mut start = Asm::default();
    start.spawn(
        |a| {
            a.i32(0);
        },
        1,
    );
    turns(&mut start, false);
    start.wait_for(TURN, 1, |a| {
        a.i32(rounds * 2);
    });
    start.i32(0).call(EXIT);
    let mut thread = Asm::default();
    turns(&mut thread, true);
    module(&start, &thread)
}

fn ping_pong() -> Result<(), String> {
    parent();
    ok_in_kernel("ping-pong", &ping_pong_module(300))
}

/// Every answer of a wait and a notify, in one thread: not equal (1), a
/// timeout of 20 ms and of 0 (2), the 64-bit wait, a notify with nobody
/// parked (0), and a static offset added to the address.
fn answers_module() -> Vec<u8> {
    let mut start = Asm::default();
    start
        .i32(WORD)
        .i32(5)
        .i64(-1)
        .wait32(0)
        .i32(1)
        .op(&[0x47])
        .exit_if(10);
    start
        .i32(WORD)
        .i32(0)
        .i64(20_000_000)
        .wait32(0)
        .i32(2)
        .op(&[0x47])
        .exit_if(11);
    start
        .i32(WORD)
        .i32(0)
        .i64(0)
        .wait32(0)
        .i32(2)
        .op(&[0x47])
        .exit_if(12);
    start.i32(WIDE).i64(9).i64(-1).op(&[0xfe, 0x02, 3, 0]);
    start.i32(1).op(&[0x47]).exit_if(13);
    start
        .i32(WIDE)
        .i64(0)
        .i64(1_000_000)
        .op(&[0xfe, 0x02, 3, 0]);
    start.i32(2).op(&[0x47]).exit_if(14);
    start.i32(WORD).i32(3).op(&[0xfe, 0x00, 2, 0]).exit_if(15);
    // WORD holds 7 now; a wait at WORD - 8 with offset 8 must see it.
    start.store_with(WORD, |a| {
        a.i32(7);
    });
    start
        .i32(WORD - 8)
        .i32(7)
        .i64(0)
        .wait32(8)
        .i32(2)
        .op(&[0x47])
        .exit_if(16);
    start
        .i32(WORD - 8)
        .i32(6)
        .i64(0)
        .wait32(8)
        .i32(1)
        .op(&[0x47])
        .exit_if(17);
    start.i32(0).call(EXIT);
    module(&start, &Asm::default())
}

fn wait_answers() -> Result<(), String> {
    parent();
    let started = crate::arch::time::monotonic_ns();
    ok("answers", &answers_module())?;
    let took = crate::arch::time::monotonic_ns() - started;
    check!(
        took >= 21_000_000,
        "the 20 ms and 1 ms waits took {took} ns"
    );
    Ok(())
}

/// A program whose `_start` is `body` then `proc_exit(0)`.
fn just(body: impl FnOnce(&mut Asm)) -> Vec<u8> {
    let mut start = Asm::default();
    body(&mut start);
    start.i32(0).call(EXIT);
    module(&start, &Asm::default())
}

/// The traps a wait or notify keeps: an unaligned address, one past the
/// memory, and an offset that carries it past (no wrap to a low address).
fn wait_traps() -> Result<(), String> {
    parent();
    let cases = [
        just(|a| {
            a.i32(WORD + 1).i32(0).i64(0).wait32(0).op(&[0x1a]);
        }),
        just(|a| {
            a.i32(WORD + 2).i32(1).op(&[0xfe, 0x00, 2, 0, 0x1a]);
        }),
        just(|a| {
            a.i32(-4).i32(0).i64(0).wait32(0).op(&[0x1a]);
        }),
        just(|a| {
            a.i32(-4).i32(0).i64(0).wait32(8).op(&[0x1a]);
        }),
        just(|a| {
            a.i32(WIDE + 4).i64(0).i64(0).op(&[0xfe, 0x02, 3, 0, 0x1a]);
        }),
    ];
    for (at, bytes) in cases.iter().enumerate() {
        let status = run(bytes, &ARGS, &ENV, &[])?;
        check!(status == TRAPPED, "trap {at}: status {status}");
    }
    Ok(())
}

/// `_start` starts two threads (arguments 0 and 1), waits until `ready`
/// of them said they run, then ends by `end`. A thread says it runs, then
/// does `tail` (its argument in local 1); with `trap_first` the first
/// traps before saying it.
fn ending_module(
    trap_first: bool,
    ready: i32,
    end: impl FnOnce(&mut Asm),
    tail: impl FnOnce(&mut Asm),
) -> Vec<u8> {
    let mut start = Asm::default();
    start.repeat(0, 2, |a| {
        a.spawn(
            |a| {
                a.get(0);
            },
            1,
        );
    });
    start.wait_for(STARTED, 1, |a| {
        a.i32(ready);
    });
    end(&mut start);
    let mut thread = Asm::default();
    if trap_first {
        thread.get(1).op(&[0x45, 0x04, 0x40, 0x00, 0x0b]);
    }
    thread.add(STARTED, |a| {
        a.i32(1);
    });
    thread.notify(STARTED, 1);
    tail(&mut thread);
    module(&start, &thread)
}

/// Park for good on a word nobody notifies; woken, trap (the program ends
/// under the wait, so it never is).
fn park(a: &mut Asm) {
    a.i32(WORD).i32(0).i64(-1).wait32(0).op(&[0x1a, 0x00]);
}

/// The modules of [`program_end`] and what each must end with:
/// `proc_exit(7)` from `_start` with both threads parked; `_start`
/// returning with them parked; a thread's trap while `_start` and the other
/// are parked; `proc_exit(9)` from a thread while `_start` and the other
/// are parked; and `proc_exit(5)` from `_start` while both threads spin in
/// their own code (the timer takes the CPU from them; the exit ends them
/// there).
fn ending_modules() -> [(Vec<u8>, u64); 5] {
    let exit = |code: i32| {
        move |a: &mut Asm| {
            a.i32(code).call(EXIT);
        }
    };
    let second_exits = |a: &mut Asm| {
        a.get(1).exit_if(9);
        park(a);
    };
    let spin = |a: &mut Asm| {
        a.op(&[0x03, 0x40, 0x0c, 0x00, 0x0b]);
    };
    [
        (ending_module(false, 2, exit(7), park), 7),
        (ending_module(false, 2, |_| {}, park), 0),
        (ending_module(true, 1, park, park), TRAPPED),
        (ending_module(false, 2, park, second_exits), 9),
        (ending_module(false, 2, exit(5), spin), 5),
    ]
}

/// A program with threads ends whole, however it ends.
fn program_end() -> Result<(), String> {
    parent();
    task::reclaim_pending();
    let free = task::free_slots();
    for (at, (bytes, want)) in ending_modules().iter().enumerate() {
        let status = run(bytes, &ARGS, &ENV, &[])?;
        check!(status == *want, "ending {at}: status {status}, not {want}");
    }
    let now = settled(&free, task::free_slots);
    check!(
        now == free,
        "a thread outlived its program: {now} free, not {free}"
    );
    Ok(())
}

/// Let the reclaimer take every thread that ended (a thread has no parent
/// to reap it).
fn settle_reclaim() {
    for _ in 0..20 {
        task::reclaim_pending();
        task::wait_sleep(task::ticks() + 1);
    }
}

/// What `now` measures once it equals `want`, or after 400 ticks of the
/// reclaimer (a loaded host may take long to end the last Workers).
fn settled<T: PartialEq>(want: &T, mut now: impl FnMut() -> T) -> T {
    for _ in 0..400 {
        task::reclaim_pending();
        let value = now();
        if value == *want {
            return value;
        }
        task::wait_sleep(task::ticks() + 1);
    }
    now()
}

/// Rounds of the soak.
const ROUNDS: usize = 44;

/// Every program above, round after round (more threads than the task
/// table has slots, so slots and Workers are reused): the slots, kernel
/// stacks, the program memory charge and the Workers held are where they
/// started.
fn soak() -> Result<(), String> {
    parent();
    let uid = crate::ipc::credentials::of(task::current()).uid;
    let memory = || crate::quota::usage(uid, crate::quota::Resource::UserMemory);
    let (churn, lock, pong) = (
        spawn_join_module(10),
        lock_module(3, 64),
        ping_pong_module(60),
    );
    let ends = ending_modules();
    let parks = crate::process::linux::wasi::atomic_parks();
    ok("warm-up", &churn)?;
    settle_reclaim();
    let held = || {
        (0..task::MAX_TASKS)
            .filter(|&slot| crate::arch::exec::worker_held(slot))
            .count()
    };
    let base = (
        task::free_slots(),
        task::diag::live_kstacks(),
        memory(),
        held(),
    );
    let started = crate::arch::time::monotonic_ns();
    let mut threads = 0u64;
    for round in 0..ROUNDS {
        ok("churn", &churn)?;
        ok("lock", &lock)?;
        ok("pong", &pong)?;
        for (at, (bytes, want)) in ends.iter().enumerate() {
            let status = run(bytes, &ARGS, &ENV, &[])?;
            check!(
                status == *want,
                "round {round}, ending {at}: status {status}"
            );
        }
        threads += 10 + 3 + 1 + 2 * ends.len() as u64;
        if (round + 1) % 11 == 0 {
            crate::trace::test!("wasm_threads_soak:INFO:rounds={}", round + 1);
        }
    }
    let each = (crate::arch::time::monotonic_ns() - started) / threads;
    let parked = crate::process::linux::wasi::atomic_parks() - parks;
    crate::trace::test!(
        "wasm_threads_soak:INFO:threads={threads} us_per_thread={} parks={parked}",
        each / 1000
    );
    check!(threads > task::MAX_TASKS as u64, "only {threads} threads");
    let after = settled(&base, || {
        (
            task::free_slots(),
            task::diag::live_kstacks(),
            memory(),
            held(),
        )
    });
    check!(after == base, "leaked: before {base:?}, after {after:?}");
    Ok(())
}
