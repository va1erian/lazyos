//! The WASI personality's files (stage WA4a), beside `wasm_wasi`: what a
//! program writes it reads back, a directory listing fills the buffer, a
//! preopen moved by `fd_renumber` stays one, a rename between two
//! directory descriptors never climbs out of either, flags that cannot
//! take effect are refused, and the spawner's preopen blocks are checked.
//! What a program creates is its owner's alone (stage WA4b2).

use alloc::vec::Vec;

use super::wasm_wasi::{call, open, parent, passed, run, with_tmp, ARGS, ENV};
use super::wasm_wasi_modules::{module, Arg, Step};
use super::*;
use crate::process::preopens;
use wasiabi::errno as e;
use wasiabi::{fdflags, oflags, rights};
use Arg::{I32, I64};
use Step::Load;

pub const CASES: &[(&str, Test)] = &[
    ("wasm_wasi_files_round_trip", files_round_trip),
    ("wasm_wasi_preopen_blocks_checked", preopen_blocks_checked),
    ("wasm_wasi_creates_private", creates_private),
];

const MSG: (u32, &[u8]) = (1024, b"WASI files\n");
/// The iovec of the message, and one over `READ` for 64 bytes.
const IOV: u32 = 1040;
const RIOV: u32 = 1056;
const OUT: u32 = 1100;
const PATHS: u32 = 1200;
const READ: u32 = 1400;
const BUF: u32 = 2048;
const PATH_TEXT: &[u8] = b"d/f../../g";
const P_D: (i32, i32) = (PATHS as i32, 1); // "d"
const P_DF: (i32, i32) = (PATHS as i32, 3); // "d/f"
const P_UPUP: (i32, i32) = (PATHS as i32 + 3, 7); // "../../g"
const P_UP: (i32, i32) = (PATHS as i32 + 6, 4); // "../g"
const P_G: (i32, i32) = (PATHS as i32 + 9, 1); // "g"

/// The data segments: the message, both iovecs and the paths.
fn data() -> Vec<(u32, Vec<u8>)> {
    let mut iovs = Vec::new();
    for (at, len) in [(MSG.0, MSG.1.len() as u32), (0, 0), (READ, 64)] {
        iovs.extend_from_slice(&at.to_le_bytes());
        iovs.extend_from_slice(&len.to_le_bytes());
    }
    alloc::vec![
        (MSG.0, MSG.1.to_vec()),
        (IOV, iovs),
        (PATHS, PATH_TEXT.to_vec()),
    ]
}

fn path(name: &'static str, fd: i32, at: (i32, i32), expect: u16) -> Step {
    call(name, &[I32(fd), I32(at.0), I32(at.1)], expect)
}

fn rename(from: (i32, (i32, i32)), to: (i32, (i32, i32)), expect: u16) -> Step {
    let (old, new) = (from.1, to.1);
    let args = [
        I32(from.0),
        I32(old.0),
        I32(old.1),
        I32(to.0),
        I32(new.0),
        I32(new.1),
    ];
    call("path_rename", &args, expect)
}

/// The script of [`files_round_trip`], under the preopen `/tmp` (fd 3).
fn script() -> Vec<u8> {
    let imports = [
        "path_create_directory",
        "path_open",
        "fd_write",
        "fd_seek",
        "fd_read",
        "fd_pread",
        "fd_fdstat_set_flags",
        "fd_close",
        "fd_readdir",
        "fd_renumber",
        "fd_prestat_get",
        "path_rename",
        "path_filestat_get",
        "path_unlink_file",
        "path_remove_directory",
        "proc_exit",
    ];
    let o = OUT as i32;
    let rw = (rights::FD_READ | rights::FD_WRITE) as i64;
    let read = rights::FD_READ as i64;
    let (creat, trunc) = (i32::from(oflags::CREAT), i32::from(oflags::TRUNC));
    let dir = i32::from(oflags::DIRECTORY);
    let len = MSG.1.len() as i32;
    let steps = [
        path("path_create_directory", 3, P_D, e::SUCCESS),
        open(3, P_DF, creat, rw, e::SUCCESS),
        Load(OUT, 4),
        call(
            "fd_write",
            &[I32(4), I32(IOV as i32), I32(1), I32(o + 4)],
            e::SUCCESS,
        ),
        call("fd_seek", &[I32(4), I64(0), I32(0), I32(o + 8)], e::SUCCESS),
        call(
            "fd_read",
            &[I32(4), I32(RIOV as i32), I32(1), I32(o + 4)],
            e::SUCCESS,
        ),
        Load(OUT + 4, len),
        Load(READ, i32::from_le_bytes(*b"WASI")),
        call(
            "fd_pread",
            &[I32(4), I32(RIOV as i32), I32(1), I64(5), I32(o + 4)],
            e::SUCCESS,
        ),
        Load(OUT + 4, len - 5),
        Load(READ, i32::from_le_bytes(*b"file")),
        // `APPEND` cannot change after the open; `NONBLOCK` can.
        call(
            "fd_fdstat_set_flags",
            &[I32(4), I32(i32::from(fdflags::APPEND))],
            e::NOTSUP,
        ),
        call(
            "fd_fdstat_set_flags",
            &[I32(4), I32(i32::from(fdflags::NONBLOCK))],
            e::SUCCESS,
        ),
        call("fd_close", &[I32(4)], e::SUCCESS),
        // Truncating without the right to write.
        open(3, P_DF, trunc, read, e::NOTCAPABLE),
        // `d` lists `f` (and whatever `.` and `..` the stream has): a
        // buffer of 30 bytes comes back full, the entry cut.
        open(3, P_D, dir, read, e::SUCCESS),
        call(
            "fd_readdir",
            &[I32(4), I32(BUF as i32), I32(30), I64(0), I32(o + 4)],
            e::SUCCESS,
        ),
        Load(OUT + 4, 30),
        // The preopen moved onto 4 (closing `d`) is still one; 3 is closed.
        call("fd_renumber", &[I32(3), I32(4)], e::SUCCESS),
        call("fd_prestat_get", &[I32(4), I32(o + 4)], e::SUCCESS),
        call("fd_prestat_get", &[I32(3), I32(o + 4)], e::BADF),
        // A rename between two directory descriptors, and none out of them.
        open(4, P_D, dir, read, e::SUCCESS),
        Load(OUT, 3),
        rename((4, P_DF), (3, P_G), e::SUCCESS),
        call(
            "path_filestat_get",
            &[I32(3), I32(0), I32(P_G.0), I32(P_G.1), I32(BUF as i32)],
            e::SUCCESS,
        ),
        Load(BUF + 32, len),
        rename((3, P_G), (4, P_UP), e::NOTCAPABLE),
        rename((3, P_G), (3, P_UPUP), e::NOTCAPABLE),
        rename((3, P_UP), (3, P_G), e::NOTCAPABLE),
        path("path_unlink_file", 3, P_G, e::SUCCESS),
        call("fd_close", &[I32(3)], e::SUCCESS),
        path("path_remove_directory", 4, P_D, e::SUCCESS),
    ];
    let data = data();
    let refs: Vec<(u32, &[u8])> = data.iter().map(|(at, bytes)| (*at, &bytes[..])).collect();
    module(&imports, &refs, &steps)
}

/// Write, read back, list, move a preopen, rename across descriptors, and
/// the flags that cannot take effect, all under a `/tmp` preopen.
fn files_round_trip() -> Result<(), String> {
    parent();
    with_tmp(|| passed("files", run(&script(), &ARGS, &ENV, b"/tmp\0")?))
}

/// A file and a directory a WASI program creates are its owner's alone
/// (0600 and 0700, whatever the umask lets through): WASI cannot ask for a
/// mode, and the apps that ask for one on the PC ask for these.
fn creates_private() -> Result<(), String> {
    use crate::fs::vfs::Id;
    let imports = [
        "path_create_directory",
        "path_open",
        "fd_close",
        "proc_exit",
    ];
    let rw = (rights::FD_READ | rights::FD_WRITE) as i64;
    let steps = [
        path("path_create_directory", 3, P_D, e::SUCCESS),
        open(3, P_G, i32::from(oflags::CREAT), rw, e::SUCCESS),
        Load(OUT, 4),
        call("fd_close", &[I32(4)], e::SUCCESS),
    ];
    let data = data();
    let refs: Vec<(u32, &[u8])> = data.iter().map(|(at, bytes)| (*at, &bytes[..])).collect();
    parent();
    with_tmp(|| {
        let previous = crate::fs::abi_set_umask(0);
        let status = run(&module(&imports, &refs, &steps), &ARGS, &ENV, b"/tmp\0");
        crate::fs::abi_set_umask(previous);
        passed("creates", status?)?;
        for (path, want) in [("/tmp/d", 0o700), ("/tmp/g", 0o600)] {
            let meta = crate::fs::abi_stat(Id::ROOT, path).map_err(|e| format!("{path}: {e:?}"))?;
            check!(
                meta.mode & 0o7777 == want,
                "{path} has mode {:o}",
                meta.mode
            );
        }
        Ok(())
    })
}

/// The spawner's preopen blocks: plain absolute paths in normal form, as
/// many as it says, within the limits; everything else is refused.
fn preopen_blocks_checked() -> Result<(), String> {
    let good: [(&[u8], u64); 3] = [(b"/\0", 1), (b"/tmp\0", 1), (b"/tmp\0/home/user\0", 2)];
    for (block, count) in good {
        check!(preopens::valid(block, count), "refused {block:?} x{count}");
    }
    let long = alloc::vec![b'a'; preopens::BLOCK_MAX as usize];
    let mut too_long = alloc::vec![b'/'];
    too_long.extend_from_slice(&long);
    too_long.push(0);
    let nine = b"/a\0/b\0/c\0/d\0/e\0/f\0/g\0/h\0/i\0";
    let bad: [(&[u8], u64); 13] = [
        (b"tmp\0", 1),
        (b"/tmp/\0", 1),
        (b"/tmp/../etc\0", 1),
        (b"/tmp/./x\0", 1),
        (b"//tmp\0", 1),
        (b"\0", 1),
        (b"/tmp", 1),
        (b"/tmp\0", 2),
        (b"/tmp\0/x\0", 1),
        (b"/tmp\0", 0),
        (b"/\xff\0", 1),
        (nine, 9),
        (&too_long, 1),
    ];
    for (block, count) in bad {
        check!(!preopens::valid(block, count), "took {block:?} x{count}");
    }
    Ok(())
}
