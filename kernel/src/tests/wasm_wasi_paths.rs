//! The WASI personality's path walk and long calls (stage WA4a, the
//! coordinator's review): `..` steps out of directories only, a trailing
//! `/` means a directory, `rmdir` of a name ending in `.` is refused, a
//! path stays below `PATH_MAX`, synchronous-write flags are refused, a
//! directory listing resumes from any cookie it returned, and a large
//! `random_get` lets other tasks run while it fills.

use alloc::format;
use alloc::vec::Vec;

use super::wasm_wasi::{call, open, parent, passed, run, with_tmp, ARGS, ENV};
use super::wasm_wasi_modules::{module, module_pages, Arg, Step};
use super::*;
use crate::task;
use wasiabi::errno as e;
use wasiabi::{fdflags, oflags, rights};
use Arg::{I32, I64};
use Step::Load;

pub const CASES: &[(&str, Test)] = &[
    ("wasm_wasi_paths_walk_the_tree", paths_walk_the_tree),
    ("wasm_wasi_opens_no_fifo", opens_no_fifo),
    ("wasm_wasi_readdir_resumes", readdir_resumes),
    ("wasm_wasi_readdir_many_windows", readdir_many_windows),
    (
        "wasm_wasi_random_get_shares_the_cpu",
        random_get_shares_the_cpu,
    ),
];

const OUT: u32 = 1100;
const PATHS: u32 = 1200;
const BUF: u32 = 8192;
/// The paths, by offset in [`PATH_TEXT`]; a 4092-byte name follows it.
const PATH_TEXT: &[u8] = b"d/f/..d/f/d/.d/fe/";
const P_D: (i32, i32) = (PATHS as i32, 1); // "d"
const P_DF: (i32, i32) = (PATHS as i32, 3); // "d/f"
const P_DF_UP: (i32, i32) = (PATHS as i32, 6); // "d/f/.."
const P_DF_SLASH: (i32, i32) = (PATHS as i32 + 6, 4); // "d/f/"
const P_D_SLASH: (i32, i32) = (PATHS as i32 + 10, 2); // "d/"
const P_D_DOT: (i32, i32) = (PATHS as i32 + 10, 3); // "d/."
const P_E_SLASH: (i32, i32) = (PATHS as i32 + 16, 2); // "e/"
const LONG: u32 = 1300;
const LONG_LEN: usize = 4092;

/// The script's module: `imports`, the paths and the long name.
fn script(imports: &[&'static str], steps: &[Step]) -> Vec<u8> {
    let long = alloc::vec![b'a'; LONG_LEN];
    module(imports, &[(PATHS, PATH_TEXT), (LONG, &long)], steps)
}

fn path(name: &'static str, at: (i32, i32), expect: u16) -> Step {
    call(name, &[I32(3), I32(at.0), I32(at.1)], expect)
}

/// `path_open(3, d/f)` for reading with descriptor flags `flags`.
fn open_with(flags: u16, expect: u16) -> Step {
    let args = [
        I32(3),
        I32(0),
        I32(P_DF.0),
        I32(P_DF.1),
        I32(0),
        I64(rights::FD_READ as i64),
        I64(0),
        I32(i32::from(flags)),
        I32(OUT as i32),
    ];
    call("path_open", &args, expect)
}

/// The walk's script under the preopen `/tmp` (fd 3).
fn walking() -> Vec<u8> {
    let imports = [
        "path_create_directory",
        "path_open",
        "fd_close",
        "path_unlink_file",
        "path_remove_directory",
        "proc_exit",
    ];
    let rw = (rights::FD_READ | rights::FD_WRITE) as i64;
    let read = rights::FD_READ as i64;
    let creat = i32::from(oflags::CREAT);
    let long = (LONG as i32, LONG_LEN as i32);
    script(
        &imports,
        &[
            path("path_create_directory", P_D, e::SUCCESS),
            open(3, P_DF, creat, rw, e::SUCCESS),
            call("fd_close", &[I32(4)], e::SUCCESS),
            // `..` steps out of a directory only; a trailing `/` names one.
            open(3, P_DF_UP, 0, read, e::NOTDIR),
            open(3, P_DF_SLASH, 0, read, e::NOTDIR),
            path("path_unlink_file", P_DF_SLASH, e::NOTDIR),
            path("path_unlink_file", P_D_SLASH, e::ISDIR),
            // `rmdir` of a name ending in `.` removes nothing.
            path("path_remove_directory", P_D_DOT, e::INVAL),
            // A path past `PATH_MAX` once under `/tmp`.
            open(3, long, creat, rw, e::NAMETOOLONG),
            path("path_create_directory", long, e::NAMETOOLONG),
            // Synchronous writes are refused, not dropped.
            open_with(fdflags::DSYNC, e::NOTSUP),
            open_with(fdflags::SYNC, e::NOTSUP),
            open_with(fdflags::RSYNC, e::NOTSUP),
            // A new directory named with a trailing `/`.
            path("path_create_directory", P_E_SLASH, e::SUCCESS),
            path("path_remove_directory", P_E_SLASH, e::SUCCESS),
            path("path_unlink_file", P_DF, e::SUCCESS),
            path("path_remove_directory", P_D, e::SUCCESS),
        ],
    )
}

/// POSIX's walk, not a lexical fold: `file/..` and `file/` are `NOTDIR`,
/// `dir/` is no file to unlink, `rmdir dir/.` is `INVAL`, long paths are
/// `NAMETOOLONG`, and `DSYNC`/`SYNC`/`RSYNC` are `NOTSUP`.
fn paths_walk_the_tree() -> Result<(), String> {
    parent();
    with_tmp(|| passed("walk", run(&walking(), &ARGS, &ENV, b"/tmp\0")?))
}

/// A FIFO where a file is expected stops no program: `path_open` refuses it at
/// once, whatever it asks for.
fn opens_no_fifo() -> Result<(), String> {
    use crate::fs::vfs::Id;
    parent();
    with_tmp(|| {
        let failed = |error| format!("{error:?}");
        crate::fs::abi_mkdir(Id::ROOT, "/tmp/d", 0o700).map_err(failed)?;
        crate::fs::abi_mkfifo(Id::ROOT, "/tmp/d/f", 0o600).map_err(failed)?;
        let rw = (rights::FD_READ | rights::FD_WRITE) as i64;
        let creat = i32::from(oflags::CREAT);
        let steps = [
            open_with(0, e::NOTSUP),
            open_with(fdflags::NONBLOCK, e::NOTSUP),
            open(3, P_DF, 0, rights::FD_WRITE as i64, e::NOTSUP),
            open(3, P_DF, creat, rw, e::NOTSUP),
        ];
        let module = script(&["path_open", "proc_exit"], &steps);
        passed("fifo", run(&module, &ARGS, &ENV, b"/tmp\0")?)
    })
}

/// `fd_readdir(4, at, 4096, cookie)`, its `bufused` at `OUT + 4`.
fn readdir(at: u32, cookie: i64) -> Step {
    let args = [
        I32(4),
        I32(at as i32),
        I32(4096),
        I64(cookie),
        I32(OUT as i32 + 4),
    ];
    call("fd_readdir", &args, e::SUCCESS)
}

/// The listing's script: `d` holds `f`, so its stream is `.`, `..` and
/// `f`, 24 bytes each (`linux_dirent64`, names this short), and the
/// cookies after them are 24, 48 and 72.
fn listing() -> Vec<u8> {
    let imports = [
        "path_create_directory",
        "path_open",
        "fd_close",
        "fd_readdir",
        "path_unlink_file",
        "path_remove_directory",
        "proc_exit",
    ];
    let rw = (rights::FD_READ | rights::FD_WRITE) as i64;
    let read = rights::FD_READ as i64;
    let (creat, dir) = (i32::from(oflags::CREAT), i32::from(oflags::DIRECTORY));
    // Fresh memory for each listing, so the bytes after an entry are 0.
    let (whole, resumed, end) = (BUF, BUF + 4096, BUF + 8192);
    script(
        &imports,
        &[
            path("path_create_directory", P_D, e::SUCCESS),
            open(3, P_DF, creat, rw, e::SUCCESS),
            call("fd_close", &[I32(4)], e::SUCCESS),
            open(3, P_D, dir, read, e::SUCCESS),
            Load(OUT, 4),
            // The whole listing: three entries, 24 + 1, 24 + 2 and 24 + 1 bytes.
            readdir(whole, 0),
            Load(OUT + 4, 76),
            Load(whole, 24),
            // From the cookie after `..` (the second entry's `d_next`):
            // `f` alone, its `d_next` the end.
            readdir(resumed, 48),
            Load(OUT + 4, 25),
            Load(resumed, 72),
            Load(resumed + 16, 1),
            Load(resumed + 24, i32::from(b'f')),
            // A cookie inside a record gives no made-up entry, and one
            // past the end gives the end.
            readdir(end, 30),
            Load(OUT + 4, 0),
            readdir(end, 72),
            Load(OUT + 4, 0),
            readdir(end, 1 << 40),
            Load(OUT + 4, 0),
            call("fd_close", &[I32(4)], e::SUCCESS),
            path("path_unlink_file", P_DF, e::SUCCESS),
            path("path_remove_directory", P_D, e::SUCCESS),
        ],
    )
}

/// A listing resumes from any cookie it returned, and a cookie it did not
/// return gives no entry made of the stream's middle.
fn readdir_resumes() -> Result<(), String> {
    parent();
    with_tmp(|| passed("listing", run(&listing(), &ARGS, &ENV, b"/tmp\0")?))
}

/// Files in the large directory: `f000` to `f299`, 24-byte records each
/// (7,248 stream bytes with `.` and `..`, past the suite kernel's 4 KiB
/// window), and 28-byte WASI entries (8,451 bytes in all).
const MANY: usize = 300;
const MANY_BYTES: i32 = MANY as i32 * 28 + 25 + 26;

/// `fd_readdir(4, BUF, len, 0)`, its `bufused` at `OUT + 4`.
fn readdir_len(len: i32) -> Step {
    let args = [
        I32(4),
        I32(BUF as i32),
        I32(len),
        I64(0),
        I32(OUT as i32 + 4),
    ];
    call("fd_readdir", &args, e::SUCCESS)
}

/// The large directory `d` (made by the case) listed whole into 64 KiB,
/// then into a buffer it fills.
fn many() -> Vec<u8> {
    let imports = ["path_open", "fd_readdir", "fd_close", "proc_exit"];
    let read = rights::FD_READ as i64;
    script(
        &imports,
        &[
            open(3, P_D, i32::from(oflags::DIRECTORY), read, e::SUCCESS),
            Load(OUT, 4),
            readdir_len(65536),
            Load(OUT + 4, MANY_BYTES),
            readdir_len(5000),
            Load(OUT + 4, 5000),
            call("fd_close", &[I32(4)], e::SUCCESS),
        ],
    )
}

/// A listing longer than one look of the stream is written out a window
/// at a time (the kernel never holds more than one window's entries, so
/// a buffer of any size costs it no more): every entry arrives, and a
/// buffer it fills is filled.
fn readdir_many_windows() -> Result<(), String> {
    use crate::fs::vfs::Id;
    parent();
    with_tmp(|| {
        let fail = |error| format!("{error:?}");
        crate::fs::abi_mkdir(Id::ROOT, "/tmp/d", 0o755).map_err(fail)?;
        for n in 0..MANY {
            let name = format!("/tmp/d/f{n:03}");
            crate::fs::abi_create(Id::ROOT, &name, 0o644).map_err(fail)?;
        }
        let _ = crate::process::linux::wasi::readdir_held_max();
        passed("many", run(&many(), &ARGS, &ENV, b"/tmp\0")?)?;
        // One window's entries at most (a WASI entry is up to a quarter
        // longer than its record: 24 header bytes against 19 and the
        // record's padding), never the whole listing.
        let held = crate::process::linux::wasi::readdir_held_max();
        let window = crate::process::linux::wasi::READDIR_WINDOW;
        let bound = window + window / 4;
        check!(
            held <= bound && bound < MANY_BYTES as usize,
            "one look held {held} entry bytes, past one window ({bound}) of {MANY_BYTES}"
        );
        Ok(())
    })
}

/// The memory of the fill: 1024 pages (64 MiB), all but the first
/// filled.
const FILL_PAGES: u32 = 1024;
const FILL_AT: u32 = 65536;

/// Spawn `bytes` and wait for it to end well, a tick at a time: how long
/// it lived, in microseconds.
fn life(bytes: &[u8]) -> Result<u64, String> {
    let child = task::spawn_linux_child_env("wasifill", bytes, &ARGS, &ENV)
        .map_err(|error| format!("spawn: {error}"))?;
    let born = crate::arch::time::monotonic_ns();
    for _ in 0..40_000 {
        if let Some(status) = task::reap_child_slot(child) {
            check!(status == 0, "the program ended with {status}");
            return Ok((crate::arch::time::monotonic_ns() - born) / 1000);
        }
        task::wait_sleep(task::ticks() + 1);
    }
    Err(format!("program {child} never ended"))
}

/// A `random_get` of all but the first 64 KiB of a 64 MiB memory in one
/// call fills it all and offers the CPU to other tasks between every
/// 64 KiB (WASI bounds no call, and a poll point never switches): 1022
/// turns, each with the ticks the windows
/// latched expired first, so a sleeper whose time came runs.
fn random_get_shares_the_cpu() -> Result<(), String> {
    parent();
    let pages = (FILL_PAGES, FILL_PAGES);
    let len = FILL_PAGES * 65536 - FILL_AT;
    let at = FILL_AT as i32;
    let fill = [call("random_get", &[I32(at), I32(len as i32)], e::SUCCESS)];
    let filling = module_pages(pages, &["random_get", "proc_exit"], &[], &fill);
    let before = crate::process::linux::wasi::random_turns();
    let lived = life(&filling)?;
    let turns = crate::process::linux::wasi::random_turns() - before;
    crate::trace::test!("wasm_wasi_random_get_shares_the_cpu:INFO:life_us={lived} turns={turns}");
    let chunks = u64::from(len) / (64 * 1024);
    check!(
        turns == chunks - 1,
        "{turns} turns in a fill of {chunks} chunks"
    );
    Ok(())
}
