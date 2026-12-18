//! `stdcheck`: the first `std` program on the WebAssembly kernel (stage
//! WA4a, docs/arch-abstraction-plan.md 5.3), built for
//! `wasm32-wasip1-threads` and started by `init`'s boot self-test
//! (`user/src/bin/init/wasi.rs`) as the `user` account with `/tmp` as its
//! one preopen. Each step uses the standard library the way an app does,
//! through WASI, and checks what came back.
//!
//! Lines (parsed by `tools/wasm/judge.py`):
//!   `WASI:STDCHECK:STEP:<name>` per step passed,
//!   `WASI:STDCHECK:PASS ms=<run> pages=<memory>` at the end, or `WASI:STDCHECK:FAIL:<step> <why>`
//!   (exit 1). A fixture writes them itself: it runs on no LazyOS crate.

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A step passed.
fn step(name: &str) {
    println!("WASI:STDCHECK:STEP:{name}");
}

/// A step failed: say why and end with status 1.
fn fail(name: &str, why: &str) -> ! {
    println!("WASI:STDCHECK:FAIL:{name} {why}");
    std::process::exit(1)
}

/// `ok`, or the step fails.
fn check(name: &str, ok: bool, why: &str) {
    if !ok {
        fail(name, why);
    }
}

/// The arguments and environment `init` gave: one argument with a space.
fn args_and_env() {
    let args: Vec<String> = std::env::args().collect();
    check(
        "args",
        args.len() == 3 && args[1] == "--check" && args[2] == "two words",
        &format!("{args:?}"),
    );
    step("args");
    check(
        "env",
        std::env::var("STDCHECK").as_deref() == Ok("yes"),
        "STDCHECK is not yes",
    );
    step("env");
}

/// The wall clock is past 2020, the monotonic one moves, and a sleep
/// (`poll_oneoff` on a clock) lasts at least as long as asked.
fn clocks() {
    let wall = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    check(
        "time",
        wall.as_secs() > 1_577_836_800,
        "the wall clock is before 2020",
    );
    let start = Instant::now();
    std::thread::sleep(Duration::from_millis(20));
    let slept = start.elapsed();
    check(
        "sleep",
        slept >= Duration::from_millis(20),
        &format!("{slept:?}"),
    );
    step("time");
}

/// A `HashMap` seeds itself from `random_get`, and the heap grows the
/// memory by itself.
fn heap() {
    let mut map = HashMap::new();
    for key in 0..10_000u32 {
        map.insert(key, key.wrapping_mul(2_654_435_761));
    }
    check(
        "heap",
        map.len() == 10_000 && map[&7] == 7u32.wrapping_mul(2_654_435_761),
        "map",
    );
    let big = vec![0x5au8; 8 << 20];
    check("heap", big.iter().all(|byte| *byte == 0x5a), "8 MiB");
    step("heap");
}

/// Files in the one preopen, `/tmp`: write, read back, list, stat, a
/// directory made and removed.
fn files() {
    let dir = format!("{}/stdcheck", fhs::mount::TMP);
    let dir = dir.as_str();
    let _ = fs::remove_dir_all(dir);
    fs::create_dir(dir).unwrap_or_else(|error| fail("files", &format!("mkdir {error}")));
    let path = format!("{dir}/note.txt");
    let text = b"written through WASI\n";
    let mut file =
        fs::File::create(&path).unwrap_or_else(|error| fail("files", &format!("create {error}")));
    file.write_all(text)
        .unwrap_or_else(|error| fail("files", &format!("write {error}")));
    drop(file);
    let mut back = Vec::new();
    fs::File::open(&path)
        .and_then(|mut file| file.read_to_end(&mut back))
        .unwrap_or_else(|error| fail("files", &format!("read {error}")));
    check(
        "files",
        back == text,
        "the bytes read are not the bytes written",
    );
    let len = fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    check("files", len == text.len() as u64, &format!("size {len}"));
    let names: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|error| fail("files", &format!("read_dir {error}")))
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    check(
        "files",
        names.iter().any(|name| name == "note.txt"),
        &format!("{names:?}"),
    );
    fs::remove_file(&path).unwrap_or_else(|error| fail("files", &format!("unlink {error}")));
    fs::remove_dir(dir).unwrap_or_else(|error| fail("files", &format!("rmdir {error}")));
    check(
        "files",
        fs::metadata(dir).is_err(),
        "the directory is still there",
    );
    step("files");
}

/// What the program was not given stays out of reach: a directory no
/// preopen covers (wasi-libc refuses it before the kernel sees it, as it
/// finds no preopen for the path) and a `..` out of the one it has (the
/// kernel's `NOTCAPABLE`; the suite's `wasm_wasi_preopen_contains` checks
/// the kernel's side directly).
fn confinement() {
    check(
        "confined",
        fs::read(fhs::etc::PASSWD).is_err(),
        "read the accounts",
    );
    let climb = format!("{}/..{}", fhs::mount::TMP, fhs::etc::PASSWD);
    check("confined", fs::read(&climb).is_err(), "climbed out of /tmp");
    let planted = format!("{}/stdcheck-was-here", fhs::SYSTEM_BIN);
    check(
        "confined",
        fs::write(&planted, b"x").is_err(),
        "wrote under /system/bin",
    );
    step("confined");
}

/// A thread starts and is joined, and does I/O the main thread checks: it
/// prints, and writes a file in the preopen the main thread reads back
/// (stage WA4b: a thread's calls copy through the same program memory on
/// its own Worker; `threadcheck` does the rest).
fn threads() {
    let path = format!("{}/stdcheck-thread", fhs::mount::TMP);
    let theirs = path.clone();
    let joined = std::thread::Builder::new()
        .spawn(move || {
            println!("WASI:STDCHECK:THREAD:says hello");
            fs::write(&theirs, b"from a thread").is_ok()
        })
        .map(|handle| handle.join());
    check(
        "threads",
        matches!(joined, Ok(Ok(true))),
        "a thread did not start, join or write",
    );
    let read = fs::read(&path);
    check(
        "threads",
        read.as_deref().ok() == Some(&b"from a thread"[..]),
        "the thread's file did not read back",
    );
    check("threads", fs::remove_file(&path).is_ok(), "remove");
    step("threads");
}

fn main() {
    let started = Instant::now();
    args_and_env();
    clocks();
    heap();
    files();
    confinement();
    threads();
    let _ = std::io::stdout().flush();
    // Its run and its memory in 64 KiB pages (`portability.md` reports them).
    println!(
        "WASI:STDCHECK:PASS ms={} pages={}",
        started.elapsed().as_millis(),
        core::arch::wasm32::memory_size(0)
    );
}
