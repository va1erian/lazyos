//! `threadcheck`: threads in a `std` program on the WebAssembly kernel
//! (stage WA4b, docs/arch-abstraction-plan.md 5.3), built for
//! `wasm32-wasip1-threads` and started by `init`'s boot self-test after
//! `stdcheck`, as the `user` account with no preopen. Each step uses the
//! standard library's threads the way an app does: `wasi.thread-spawn`
//! starts them, and every wait in `Mutex`, `Condvar`, `join` and the
//! allocator's lock is the kernel's (the loader turned the module's
//! `memory.atomic.wait`/`notify` into kernel calls, `libs/wasmprog`).
//!
//! Lines (parsed by `tools/wasm/judge.py`):
//!   `WASI:THREADCHECK:STEP:<name>` per step passed,
//!   `WASI:THREADCHECK:PASS ms=<run> pages=<memory>` at the end, or
//!   `WASI:THREADCHECK:FAIL:<step> <why>` (exit 1). A fixture writes them
//!   itself: it runs on no LazyOS crate.

use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// A step passed.
fn step(name: &str) {
    println!("WASI:THREADCHECK:STEP:{name}");
}

/// A step failed: say why and end with status 1.
fn fail(name: &str, why: &str) -> ! {
    println!("WASI:THREADCHECK:FAIL:{name} {why}");
    std::process::exit(1)
}

/// `ok`, or the step fails.
fn check(name: &str, ok: bool, why: &str) {
    if !ok {
        fail(name, why);
    }
}

/// Spawn `count` threads that each return a value, and join them all.
fn spawn_join() {
    let handles: Vec<_> = (0..4u32)
        .map(|n| {
            thread::Builder::new()
                .spawn(move || n * 10)
                .unwrap_or_else(|error| fail("spawn", &format!("{error}")))
        })
        .collect();
    let sum: u32 = handles
        .into_iter()
        .map(|handle| {
            handle
                .join()
                .unwrap_or_else(|_| fail("spawn", "a join failed"))
        })
        .sum();
    check("spawn", sum == 60, &format!("sum {sum}"));
    step("spawn");
}

/// Four threads add to one counter under a `Mutex`, contended: every
/// increment must land.
fn contended_mutex() {
    const THREADS: u32 = 4;
    const ROUNDS: u32 = 2000;
    let counter = Arc::new(Mutex::new(0u32));
    let handles: Vec<_> = (0..THREADS)
        .map(|_| {
            let counter = Arc::clone(&counter);
            thread::spawn(move || {
                for round in 0..ROUNDS {
                    let mut held = counter.lock().unwrap_or_else(|_| fail("mutex", "poisoned"));
                    *held += 1;
                    // Hold the lock across a yield now and then, so the
                    // others find it taken and wait in the kernel.
                    if round % 64 == 0 {
                        thread::yield_now();
                    }
                }
            })
        })
        .collect();
    for handle in handles {
        handle
            .join()
            .unwrap_or_else(|_| fail("mutex", "a join failed"));
    }
    let total = *counter.lock().unwrap_or_else(|_| fail("mutex", "poisoned"));
    check(
        "mutex",
        total == THREADS * ROUNDS,
        &format!("total {total}"),
    );
    step("mutex");
}

/// Two threads hand a turn back and forth through a `Condvar`.
fn condvar_ping_pong() {
    const ROUNDS: u32 = 500;
    let pair = Arc::new((Mutex::new(0u32), Condvar::new()));
    let other = Arc::clone(&pair);
    let pong = thread::spawn(move || {
        let (lock, turn) = &*other;
        for round in 0..ROUNDS {
            let mut value = lock.lock().unwrap_or_else(|_| fail("condvar", "poisoned"));
            while *value != round * 2 + 1 {
                value = turn
                    .wait(value)
                    .unwrap_or_else(|_| fail("condvar", "poisoned"));
            }
            *value += 1;
            turn.notify_one();
        }
    });
    let (lock, turn) = &*pair;
    for round in 0..ROUNDS {
        let mut value = lock.lock().unwrap_or_else(|_| fail("condvar", "poisoned"));
        while *value != round * 2 {
            value = turn
                .wait(value)
                .unwrap_or_else(|_| fail("condvar", "poisoned"));
        }
        *value += 1;
        turn.notify_one();
    }
    pong.join()
        .unwrap_or_else(|_| fail("condvar", "a join failed"));
    let last = *lock.lock().unwrap_or_else(|_| fail("condvar", "poisoned"));
    check("condvar", last == ROUNDS * 2, &format!("last {last}"));
    step("condvar");
}

/// A `Condvar` wait with a timeout nobody ends early lasts its time.
fn timed_wait() {
    let pair = (Mutex::new(false), Condvar::new());
    let start = Instant::now();
    let held = pair.0.lock().unwrap_or_else(|_| fail("timed", "poisoned"));
    let (_held, result) = pair
        .1
        .wait_timeout(held, Duration::from_millis(30))
        .unwrap_or_else(|_| fail("timed", "poisoned"));
    let waited = start.elapsed();
    check("timed", result.timed_out(), "woken early");
    check(
        "timed",
        waited >= Duration::from_millis(30),
        &format!("{waited:?}"),
    );
    step("timed");
}

/// A channel and a barrier between several threads, and many short-lived
/// threads one after another (each allocates, so the allocator's lock is
/// shared).
fn channel_and_churn() {
    let (send, receive) = mpsc::channel();
    let barrier = Arc::new(Barrier::new(3));
    let handles: Vec<_> = (0..3u32)
        .map(|n| {
            let send = send.clone();
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                send.send(vec![n; 64])
                    .unwrap_or_else(|_| fail("channel", "send"));
            })
        })
        .collect();
    drop(send);
    let got: u32 = receive.iter().map(|block| block[63]).sum();
    for handle in handles {
        handle
            .join()
            .unwrap_or_else(|_| fail("channel", "a join failed"));
    }
    check("channel", got == 3, &format!("got {got}"));
    step("channel");
    let ran = Arc::new(AtomicU32::new(0));
    for _ in 0..40 {
        let ran = Arc::clone(&ran);
        thread::spawn(move || {
            let block = vec![1u8; 4096];
            ran.fetch_add(u32::from(block[4095]), Ordering::SeqCst);
        })
        .join()
        .unwrap_or_else(|_| fail("churn", "a join failed"));
    }
    let count = ran.load(Ordering::SeqCst);
    check("churn", count == 40, &format!("ran {count}"));
    step("churn");
}

/// The program's memory now, in 64 KiB pages (`portability.md` reports it).
fn pages() -> usize {
    core::arch::wasm32::memory_size(0)
}

fn main() {
    let started = Instant::now();
    spawn_join();
    contended_mutex();
    condvar_ping_pong();
    timed_wait();
    channel_and_churn();
    let _ = std::io::stdout().flush();
    println!(
        "WASI:THREADCHECK:PASS ms={} pages={}",
        started.elapsed().as_millis(),
        pages()
    );
}
