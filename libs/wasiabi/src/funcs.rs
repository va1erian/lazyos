//! The imports a WASI program may name, each with its exact signature, and
//! the number the kernel dispatches it by (its index in [`FUNCS`]).

use crate::Val::{self, I32, I64};

/// The module of the preview 1 functions.
pub const MODULE: &str = "wasi_snapshot_preview1";
/// The module of `thread-spawn` (the wasi-threads proposal).
pub const THREADS_MODULE: &str = "wasi";

/// One import: where it comes from, its parameters and whether it returns
/// an `i32` (every function but `proc_exit` does: an errno, or for
/// `thread-spawn` a thread id or a negative number).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Func {
    pub module: &'static str,
    pub name: &'static str,
    pub params: &'static [Val],
    pub returns: bool,
}

/// A preview 1 function.
const fn f(name: &'static str, params: &'static [Val]) -> Func {
    Func {
        module: MODULE,
        name,
        params,
        returns: true,
    }
}

/// Every import the kernel serves, by number: the order is the kernel's
/// dispatch numbering and never changes meaning within a build (the
/// program names imports, never numbers).
pub const FUNCS: [Func; 47] = [
    f("args_get", &[I32, I32]),
    f("args_sizes_get", &[I32, I32]),
    f("environ_get", &[I32, I32]),
    f("environ_sizes_get", &[I32, I32]),
    f("clock_res_get", &[I32, I32]),
    f("clock_time_get", &[I32, I64, I32]),
    f("fd_advise", &[I32, I64, I64, I32]),
    f("fd_allocate", &[I32, I64, I64]),
    f("fd_close", &[I32]),
    f("fd_datasync", &[I32]),
    // 10
    f("fd_fdstat_get", &[I32, I32]),
    f("fd_fdstat_set_flags", &[I32, I32]),
    f("fd_fdstat_set_rights", &[I32, I64, I64]),
    f("fd_filestat_get", &[I32, I32]),
    f("fd_filestat_set_size", &[I32, I64]),
    f("fd_filestat_set_times", &[I32, I64, I64, I32]),
    f("fd_pread", &[I32, I32, I32, I64, I32]),
    f("fd_prestat_get", &[I32, I32]),
    f("fd_prestat_dir_name", &[I32, I32, I32]),
    f("fd_pwrite", &[I32, I32, I32, I64, I32]),
    // 20
    f("fd_read", &[I32, I32, I32, I32]),
    f("fd_readdir", &[I32, I32, I32, I64, I32]),
    f("fd_renumber", &[I32, I32]),
    f("fd_seek", &[I32, I64, I32, I32]),
    f("fd_sync", &[I32]),
    f("fd_tell", &[I32, I32]),
    f("fd_write", &[I32, I32, I32, I32]),
    f("path_create_directory", &[I32, I32, I32]),
    f("path_filestat_get", &[I32, I32, I32, I32, I32]),
    f(
        "path_filestat_set_times",
        &[I32, I32, I32, I32, I64, I64, I32],
    ),
    // 30
    f("path_link", &[I32, I32, I32, I32, I32, I32, I32]),
    f("path_open", &[I32, I32, I32, I32, I32, I64, I64, I32, I32]),
    f("path_readlink", &[I32, I32, I32, I32, I32, I32]),
    f("path_remove_directory", &[I32, I32, I32]),
    f("path_rename", &[I32, I32, I32, I32, I32, I32]),
    f("path_symlink", &[I32, I32, I32, I32, I32]),
    f("path_unlink_file", &[I32, I32, I32]),
    f("poll_oneoff", &[I32, I32, I32, I32]),
    Func {
        module: MODULE,
        name: "proc_exit",
        params: &[I32],
        returns: false,
    },
    f("proc_raise", &[I32]),
    // 40
    f("sched_yield", &[]),
    f("random_get", &[I32, I32]),
    f("sock_accept", &[I32, I32, I32]),
    f("sock_recv", &[I32, I32, I32, I32, I32, I32]),
    f("sock_send", &[I32, I32, I32, I32, I32]),
    f("sock_shutdown", &[I32, I32]),
    // 46: wasi-threads.
    Func {
        module: THREADS_MODULE,
        name: "thread-spawn",
        params: &[I32],
        returns: true,
    },
];

/// The number of the import `module`.`name`, if the kernel serves it.
pub fn find(module: &[u8], name: &[u8]) -> Option<usize> {
    FUNCS
        .iter()
        .position(|func| func.module.as_bytes() == module && func.name.as_bytes() == name)
}

/// The numbers the kernel's dispatch names (`FUNCS[nr]`).
pub mod nr {
    pub const ARGS_GET: u64 = 0;
    pub const ARGS_SIZES_GET: u64 = 1;
    pub const ENVIRON_GET: u64 = 2;
    pub const ENVIRON_SIZES_GET: u64 = 3;
    pub const CLOCK_RES_GET: u64 = 4;
    pub const CLOCK_TIME_GET: u64 = 5;
    pub const FD_ADVISE: u64 = 6;
    pub const FD_ALLOCATE: u64 = 7;
    pub const FD_CLOSE: u64 = 8;
    pub const FD_DATASYNC: u64 = 9;
    pub const FD_FDSTAT_GET: u64 = 10;
    pub const FD_FDSTAT_SET_FLAGS: u64 = 11;
    pub const FD_FDSTAT_SET_RIGHTS: u64 = 12;
    pub const FD_FILESTAT_GET: u64 = 13;
    pub const FD_FILESTAT_SET_SIZE: u64 = 14;
    pub const FD_FILESTAT_SET_TIMES: u64 = 15;
    pub const FD_PREAD: u64 = 16;
    pub const FD_PRESTAT_GET: u64 = 17;
    pub const FD_PRESTAT_DIR_NAME: u64 = 18;
    pub const FD_PWRITE: u64 = 19;
    pub const FD_READ: u64 = 20;
    pub const FD_READDIR: u64 = 21;
    pub const FD_RENUMBER: u64 = 22;
    pub const FD_SEEK: u64 = 23;
    pub const FD_SYNC: u64 = 24;
    pub const FD_TELL: u64 = 25;
    pub const FD_WRITE: u64 = 26;
    pub const PATH_CREATE_DIRECTORY: u64 = 27;
    pub const PATH_FILESTAT_GET: u64 = 28;
    pub const PATH_FILESTAT_SET_TIMES: u64 = 29;
    pub const PATH_LINK: u64 = 30;
    pub const PATH_OPEN: u64 = 31;
    pub const PATH_READLINK: u64 = 32;
    pub const PATH_REMOVE_DIRECTORY: u64 = 33;
    pub const PATH_RENAME: u64 = 34;
    pub const PATH_SYMLINK: u64 = 35;
    pub const PATH_UNLINK_FILE: u64 = 36;
    pub const POLL_ONEOFF: u64 = 37;
    pub const PROC_EXIT: u64 = 38;
    pub const PROC_RAISE: u64 = 39;
    pub const SCHED_YIELD: u64 = 40;
    pub const RANDOM_GET: u64 = 41;
    pub const SOCK_ACCEPT: u64 = 42;
    pub const SOCK_RECV: u64 = 43;
    pub const SOCK_SEND: u64 = 44;
    pub const SOCK_SHUTDOWN: u64 = 45;
    pub const THREAD_SPAWN: u64 = 46;
}
