//! The WASI personality end to end (stage WA4a): WASI modules spawned as
//! Linux-personality children of the suite's task, each on a Worker of
//! its own, their `_start` a script of calls whose results are checked in
//! the program (`wasm_wasi_modules`): a status of 0 is every step held, N
//! is step N failed. Correctness of each call family, the refusal of every
//! bad value a program can pass, the preopen's containment, the module
//! kind a personality takes, and a spawn/exit soak that ends with slots,
//! kernel stacks, quota and the preopen records where they started.

use alloc::format;
use alloc::vec::Vec;

use super::wasm_wasi_modules::{module, Arg, Step};
use super::*;
use crate::task;
use wasiabi::errno as e;
use Arg::{I32, I64};
use Step::{Call, Exit, Load, Trap};

pub const CASES: &[(&str, Test)] = &[
    ("wasm_wasi_calls_answer", calls_answer),
    ("wasm_wasi_refuses_bad_values", refuses_bad_values),
    ("wasm_wasi_preopen_contains", preopen_contains),
    (
        "wasm_wasi_kind_matches_personality",
        kind_matches_personality,
    ),
    ("wasm_wasi_spawn_exit_soak", spawn_exit_soak),
];

/// The data every script uses: a message, its iovec, a bad iovec, paths,
/// and a clock subscription (1 ms, user data 7).
const MSG: (u32, &[u8]) = (1024, b"WASI suite\n");
const IOV: u32 = 1040;
const BAD_IOV: u32 = 1048;
const OUT: u32 = 1100;
const PATHS: u32 = 1200;
const BUF: u32 = 2048;
const SUB: u32 = 3000;
const EVENTS: u32 = 3100;
const ARGV: u32 = 4000;
const ARGBUF: u32 = 4100;
/// Each path in `PATHS`, by its offset there.
const P_UP: (i32, i32) = (PATHS as i32, 6); // "../etc"
const P_ABS: (i32, i32) = (PATHS as i32 + 6, 4); // "/etc"
const P_CLIMB: (i32, i32) = (PATHS as i32 + 10, 9); // "a/../../x": a walk, and no `a`
const P_DIR: (i32, i32) = (PATHS as i32 + 19, 9); // "wasisuite"
const P_FILE: (i32, i32) = (PATHS as i32 + 19, 11); // "wasisuite/f"
const P_DOT: (i32, i32) = (PATHS as i32 + 30, 1); // "."
const PATH_TEXT: &[u8] = b"../etc/etca/../../xwasisuite/f.";

/// The data segments.
fn data() -> Vec<(u32, Vec<u8>)> {
    let mut iov = Vec::new();
    iov.extend_from_slice(&MSG.0.to_le_bytes());
    iov.extend_from_slice(&(MSG.1.len() as u32).to_le_bytes());
    iov.extend_from_slice(&0x00ff_0000u32.to_le_bytes());
    iov.extend_from_slice(&16u32.to_le_bytes());
    let mut sub = alloc::vec![0u8; 48];
    sub[0] = 7;
    sub[16] = wasiabi::clock::MONOTONIC as u8;
    sub[24..32].copy_from_slice(&1_000_000u64.to_le_bytes());
    alloc::vec![
        (MSG.0, MSG.1.to_vec()),
        (IOV, iov),
        (PATHS, PATH_TEXT.to_vec()),
        (SUB, sub),
    ]
}

/// The module of `imports` running `steps` over [`data`].
fn script(imports: &[&'static str], steps: &[Step]) -> Vec<u8> {
    let data = data();
    let refs: Vec<(u32, &[u8])> = data.iter().map(|(at, bytes)| (*at, &bytes[..])).collect();
    module(imports, &refs, steps)
}

/// `path_open(fd, 0, path, 0 oflags..., out = OUT)` with `oflags` and the
/// base rights `rights`.
pub(super) fn open(fd: i32, path: (i32, i32), oflags: i32, rights: i64, expect: u16) -> Step {
    let args = alloc::vec![
        I32(fd),
        I32(0),
        I32(path.0),
        I32(path.1),
        I32(oflags),
        I64(rights),
        I64(0),
        I32(0),
        I32(OUT as i32),
    ];
    Call("path_open", args, i32::from(expect))
}

pub(super) fn call(name: &'static str, args: &[Arg], expect: u16) -> Step {
    Call(name, args.to_vec(), i32::from(expect))
}

/// The suite's task, made the programs' parent.
pub(super) fn parent() {
    task::register_kernel();
    task::harness::switch_current(task::KERNEL_TASK);
}

/// Spawn `bytes` as a WASI child with `argv`/`envp` and the preopen block
/// `preopens` (empty: none), and wait for its status.
pub(super) fn run(
    bytes: &[u8],
    argv: &[&[u8]],
    envp: &[&[u8]],
    preopens: &[u8],
) -> Result<u64, String> {
    let child = if preopens.is_empty() {
        task::spawn_linux_child_env("wasisuite", bytes, argv, envp)
    } else {
        task::spawn_linux_child_preopens("wasisuite", bytes, argv, envp, preopens.to_vec())
    }
    .map_err(|error| format!("spawn: {error}"))?;
    for _ in 0..4_000 {
        if let Some(status) = task::reap_child_slot(child) {
            return Ok(status);
        }
        task::wait_sleep(task::ticks() + 1);
    }
    Err(format!("program {child} never ended"))
}

/// Status 0, or which step failed and the low byte of what it got.
pub(super) fn passed(what: &str, status: u64) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        let (step, got) = (status >> 8, status & 0xff);
        Err(format!("{what}: step {step} got {got} (status {status})"))
    }
}

/// Run `case` with a volume of its own as the programs' files: a ramfs at
/// `/` and another at `/tmp`, the layout `fs::mounts` builds (the suite's
/// kernel mounts none).
pub(super) fn with_tmp(case: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    use crate::fs::ramfs::RamFs;
    use crate::fs::vfs::{MountFlags, Vfs};
    let vfs = Vfs::new();
    for point in ["/", fhs::mount::TMP] {
        vfs.mount(
            point,
            alloc::sync::Arc::new(RamFs::new()),
            MountFlags::default(),
        )
        .map_err(|error| format!("mount {point}: {error:?}"))?;
    }
    let previous = crate::fs::install_abi_for_test(vfs);
    let outcome = case();
    crate::fs::restore_abi_for_test(previous);
    outcome
}

pub(super) const ARGS: [&[u8]; 2] = [b"wasi", b"a b"];
pub(super) const ENV: [&[u8]; 1] = [b"K=V"];

/// The module of [`calls_answer`].
fn answering() -> Vec<u8> {
    let imports = [
        "args_sizes_get",
        "args_get",
        "environ_sizes_get",
        "fd_write",
        "clock_time_get",
        "random_get",
        "sched_yield",
        "poll_oneoff",
        "thread-spawn",
        "fd_prestat_get",
        "fd_fdstat_get",
        "proc_exit",
    ];
    let o = OUT as i32;
    script(
        &imports,
        &[
            call("args_sizes_get", &[I32(o), I32(o + 4)], e::SUCCESS),
            Load(OUT, 2),
            Load(OUT + 4, 9),
            call(
                "args_get",
                &[I32(ARGV as i32), I32(ARGBUF as i32)],
                e::SUCCESS,
            ),
            Load(ARGV, ARGBUF as i32),
            Load(ARGV + 4, ARGBUF as i32 + 5),
            Load(ARGBUF, i32::from_le_bytes(*b"wasi")),
            call("environ_sizes_get", &[I32(o), I32(o + 4)], e::SUCCESS),
            Load(OUT, 1),
            Load(OUT + 4, 4),
            call(
                "fd_write",
                &[I32(1), I32(IOV as i32), I32(1), I32(o)],
                e::SUCCESS,
            ),
            Load(OUT, MSG.1.len() as i32),
            call("clock_time_get", &[I32(1), I64(0), I32(o + 8)], e::SUCCESS),
            call("clock_time_get", &[I32(9), I64(0), I32(o + 8)], e::INVAL),
            call("random_get", &[I32(BUF as i32), I32(16)], e::SUCCESS),
            call("sched_yield", &[], e::SUCCESS),
            call(
                "poll_oneoff",
                &[I32(SUB as i32), I32(EVENTS as i32), I32(1), I32(o)],
                e::SUCCESS,
            ),
            Load(OUT, 1),
            Load(EVENTS, 7),
            // A module with no `wasi_thread_start` has nowhere to start one.
            Call("thread-spawn", alloc::vec![I32(0)], -i32::from(e::NOSYS)),
            call("fd_prestat_get", &[I32(3), I32(o)], e::BADF),
            call("fd_fdstat_get", &[I32(1), I32(o)], e::SUCCESS),
            Load(OUT, i32::from(wasiabi::filetype::CHARACTER_DEVICE)),
        ],
    )
}

/// Each call family answers: arguments and environment from the spawn,
/// the terminal, both clocks (and a refused one), randomness, a yield, a
/// 1 ms clock wait, a thread refused cleanly, no preopen, a terminal's
/// type.
fn calls_answer() -> Result<(), String> {
    parent();
    passed("calls", run(&answering(), &ARGS, &ENV, &[])?)
}

/// Every bad value is an errno, never a fault of the kernel: memory past
/// the program's, counts past the bounds, descriptors not open or of the
/// wrong kind, a path too long.
fn refuses_bad_values() -> Result<(), String> {
    parent();
    let imports = [
        "fd_write",
        "args_get",
        "poll_oneoff",
        "random_get",
        "path_open",
        "fd_seek",
        "fd_close",
        "proc_raise",
        "fd_readdir",
        "proc_exit",
    ];
    let o = OUT as i32;
    let far = 0x7fff_fff0;
    let module = script(
        &imports,
        &[
            call(
                "fd_write",
                &[I32(1), I32(BAD_IOV as i32), I32(1), I32(o)],
                e::FAULT,
            ),
            call("fd_write", &[I32(1), I32(far), I32(1), I32(o)], e::FAULT),
            call(
                "fd_write",
                &[I32(1), I32(IOV as i32), I32(5000), I32(o)],
                e::INVAL,
            ),
            call(
                "fd_write",
                &[I32(99), I32(IOV as i32), I32(1), I32(o)],
                e::BADF,
            ),
            call(
                "fd_write",
                &[I32(1), I32(IOV as i32), I32(1), I32(far)],
                e::FAULT,
            ),
            call("args_get", &[I32(far), I32(ARGBUF as i32)], e::FAULT),
            call(
                "poll_oneoff",
                &[I32(SUB as i32), I32(EVENTS as i32), I32(0), I32(o)],
                e::INVAL,
            ),
            call(
                "poll_oneoff",
                &[I32(far), I32(EVENTS as i32), I32(1), I32(o)],
                e::FAULT,
            ),
            call("random_get", &[I32(BUF as i32), I32(2 << 20)], e::FAULT),
            open(99, P_DIR, 0, 0, e::BADF),
            open(1, P_DIR, 0, 0, e::NOTDIR),
            open(1, (PATHS as i32, 5000), 0, 0, e::NAMETOOLONG),
            open(1, (far, 8), 0, 0, e::FAULT),
            call("fd_seek", &[I32(1), I64(0), I32(0), I32(o)], e::SPIPE),
            call("fd_seek", &[I32(1), I64(0), I32(7), I32(o)], e::INVAL),
            call("fd_close", &[I32(99)], e::BADF),
            call("proc_raise", &[I32(1)], e::NOSYS),
            call(
                "fd_readdir",
                &[I32(1), I32(BUF as i32), I32(128), I64(0), I32(o)],
                e::NOTDIR,
            ),
        ],
    );
    passed("refusals", run(&module, &ARGS, &ENV, &[])?)
}

/// The module of [`preopen_contains`]: everything happens under `/tmp`.
fn contained() -> Vec<u8> {
    let imports = [
        "fd_prestat_get",
        "fd_prestat_dir_name",
        "path_open",
        "path_create_directory",
        "fd_write",
        "fd_filestat_get",
        "fd_seek",
        "fd_close",
        "path_filestat_get",
        "fd_readdir",
        "path_remove_directory",
        "path_unlink_file",
        "proc_exit",
    ];
    let o = OUT as i32;
    let rw = (wasiabi::rights::FD_READ | wasiabi::rights::FD_WRITE) as i64;
    let read = wasiabi::rights::FD_READ as i64;
    let creat = i32::from(wasiabi::oflags::CREAT);
    let dir = i32::from(wasiabi::oflags::DIRECTORY);
    let buf = BUF as i32;
    script(
        &imports,
        &[
            call("fd_prestat_get", &[I32(3), I32(o)], e::SUCCESS),
            Load(OUT, 0),
            Load(OUT + 4, 4),
            call(
                "fd_prestat_dir_name",
                &[I32(3), I32(buf), I32(4)],
                e::SUCCESS,
            ),
            Load(BUF, i32::from_le_bytes(*b"/tmp")),
            call(
                "fd_prestat_dir_name",
                &[I32(3), I32(buf), I32(3)],
                e::NAMETOOLONG,
            ),
            call("fd_prestat_get", &[I32(4), I32(o)], e::BADF),
            open(3, P_UP, 0, read, e::NOTCAPABLE),
            open(3, P_ABS, 0, read, e::NOTCAPABLE),
            open(3, P_CLIMB, 0, read, e::NOENT),
            call(
                "path_create_directory",
                &[I32(3), I32(P_DIR.0), I32(P_DIR.1)],
                e::SUCCESS,
            ),
            open(3, P_FILE, creat, rw, e::SUCCESS),
            Load(OUT, 4),
            call(
                "fd_write",
                &[I32(4), I32(IOV as i32), I32(1), I32(o + 4)],
                e::SUCCESS,
            ),
            call("fd_filestat_get", &[I32(4), I32(buf)], e::SUCCESS),
            Load(BUF + 16, i32::from(wasiabi::filetype::REGULAR_FILE)),
            Load(BUF + 32, MSG.1.len() as i32),
            call("fd_seek", &[I32(4), I64(0), I32(0), I32(o + 8)], e::SUCCESS),
            call("fd_close", &[I32(4)], e::SUCCESS),
            call(
                "path_filestat_get",
                &[I32(3), I32(0), I32(P_FILE.0), I32(P_FILE.1), I32(buf)],
                e::SUCCESS,
            ),
            Load(BUF + 32, MSG.1.len() as i32),
            open(3, P_DIR, dir, read, e::SUCCESS),
            call(
                "fd_readdir",
                &[I32(4), I32(buf), I32(256), I64(0), I32(o + 4)],
                e::SUCCESS,
            ),
            call("fd_close", &[I32(4)], e::SUCCESS),
            call(
                "path_remove_directory",
                &[I32(3), I32(P_DIR.0), I32(P_DIR.1)],
                e::NOTEMPTY,
            ),
            call(
                "path_unlink_file",
                &[I32(3), I32(P_FILE.0), I32(P_FILE.1)],
                e::SUCCESS,
            ),
            call(
                "path_remove_directory",
                &[I32(3), I32(P_DIR.0), I32(P_DIR.1)],
                e::SUCCESS,
            ),
            call(
                "path_remove_directory",
                &[I32(3), I32(P_DOT.0), I32(P_DOT.1)],
                e::INVAL,
            ),
            call("fd_close", &[I32(3)], e::SUCCESS),
            call("fd_prestat_get", &[I32(3), I32(o)], e::BADF),
        ],
    )
}

/// The preopen is descriptor 3 and names `/tmp`; a path climbing out of
/// it or absolute is `NOTCAPABLE`; inside it a directory and a file are
/// made, written, read back by `stat`, listed and removed; a closed
/// preopen is one no more.
fn preopen_contains() -> Result<(), String> {
    parent();
    with_tmp(|| passed("preopen", run(&contained(), &ARGS, &ENV, b"/tmp\0")?))
}

/// A personality runs the modules built for it only: a WASI module is no
/// native program, and a native one is no WASI program. Neither leaves a
/// slot or a charge behind.
fn kind_matches_personality() -> Result<(), String> {
    parent();
    let free = task::free_slots();
    let wasi = script(&["proc_exit"], &[Exit(0)]);
    check!(
        task::spawn_child("wasinative", &wasi[..]).is_err(),
        "a WASI module started as a native program"
    );
    let native = &super::wasm_program::MODULE[..];
    check!(
        task::spawn_linux_child_env("nativewasi", native, &ARGS, &ENV).is_err(),
        "a native module started as a WASI program"
    );
    task::reclaim_pending();
    check!(task::free_slots() == free, "a refused spawn kept its slot");
    Ok(())
}

/// Rounds of the soak; each runs three programs.
const ROUNDS: usize = 60;
/// A trapped program's status: killed by `SIGILL` (`arch/wasm/program.rs`).
const TRAPPED: u64 = 128 + 4;

/// Programs that answer, exit through `proc_exit` and trap, round after
/// round, one with a preopen: the slots, kernel stacks, the program memory
/// charge, the argument blocks and the preopen records are where they
/// started.
fn spawn_exit_soak() -> Result<(), String> {
    parent();
    with_tmp(soak)
}

fn soak() -> Result<(), String> {
    let uid = crate::ipc::credentials::of(task::current()).uid;
    let memory = || crate::quota::usage(uid, crate::quota::Resource::UserMemory);
    let (answers, exits) = (answering(), script(&["proc_exit"], &[Exit(5)]));
    let traps = script(&["proc_exit"], &[Trap]);
    let prestat = script(
        &["fd_prestat_get", "proc_exit"],
        &[call(
            "fd_prestat_get",
            &[I32(3), I32(OUT as i32)],
            e::SUCCESS,
        )],
    );
    passed("warm-up", run(&answers, &ARGS, &ENV, &[])?)?;
    task::reclaim_pending();
    let base = (
        task::free_slots(),
        task::diag::live_kstacks(),
        memory(),
        crate::process::preopens::live_count(),
        crate::process::linux::wasi::preopens_open(),
    );
    let started = crate::arch::time::monotonic_ns();
    for round in 0..ROUNDS {
        passed("answers", run(&answers, &ARGS, &ENV, &[])?)?;
        passed("prestat", run(&prestat, &ARGS, &ENV, b"/tmp\0")?)?;
        let exited = run(&exits, &ARGS, &ENV, &[])?;
        check!(exited == 5, "round {round}: proc_exit gave {exited}");
        let trapped = run(&traps, &ARGS, &ENV, b"/tmp\0")?;
        check!(trapped == TRAPPED, "round {round}: a trap gave {trapped}");
        if (round + 1) % 20 == 0 {
            crate::trace::test!("wasm_wasi_spawn_exit_soak:INFO:rounds={}", round + 1);
        }
    }
    // What one WASI program costs from spawn to reap (a compile, an
    // instance on a fresh shared memory, its calls, its teardown): the
    // number `portability.md` reports.
    let each = (crate::arch::time::monotonic_ns() - started) / (ROUNDS as u64 * 4);
    crate::trace::test!(
        "wasm_wasi_spawn_exit_soak:INFO:us_per_program={}",
        each / 1000
    );
    task::reclaim_pending();
    let after = (
        task::free_slots(),
        task::diag::live_kstacks(),
        memory(),
        crate::process::preopens::live_count(),
        crate::process::linux::wasi::preopens_open(),
    );
    check!(after == base, "leaked: before {base:?}, after {after:?}");
    Ok(())
}
