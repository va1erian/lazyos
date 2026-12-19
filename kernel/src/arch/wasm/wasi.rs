//! The WASI gate (stage WA4a, docs/arch-abstraction-plan.md 5.3): one
//! export per preview 1 function a WASI program imports, `wasi_<name>`
//! with the import's own type (`libs/wasiabi` lists them; `wasmprog`
//! refuses a module that imports one with another type). The host binds
//! the program's `wasi_snapshot_preview1.<name>` (and `wasi.thread-spawn`)
//! to the export of that name, entered as `lazyos.syscall` is: once this
//! Worker holds the CPU (`tools/wasm/host/program.mjs`).
//!
//! Each export packs its parameters into the six words of a syscall frame
//! and enters the gate every program call takes ([`program::call`]), the
//! function's number in `wasiabi::FUNCS` as the frame's syscall number.
//! The words are the parameters in order, except for the three functions
//! with more than six, whose pairs of 32-bit values share a word (low
//! half first); the Linux personality's WASI table
//! (`process::linux::wasi`) reads them back.

use super::program::{self, Gate};
use crate::process::linux::wasi::{ATOMIC_NOTIFY, ATOMIC_WAIT32, ATOMIC_WAIT64, MEMORY_GROW};
use wasiabi::nr;

/// Enter the kernel with WASI function `nr`; its errno.
fn enter(nr: u64, words: [u64; 6]) -> u32 {
    program::call(Gate::Wasi, nr, words) as u32
}

/// `words` padded to six.
fn six(words: &[u64]) -> [u64; 6] {
    let mut out = [0; 6];
    out[..words.len()].copy_from_slice(words);
    out
}

/// Two 32-bit values in one word, `low` first.
fn pair(low: u32, high: u32) -> u64 {
    u64::from(low) | u64::from(high) << 32
}

/// Exports whose parameters are all `i32`, at most six, returning an errno.
macro_rules! plain {
    ($($export:ident($($p:ident),*) = $nr:ident;)*) => {$(
        #[no_mangle]
        pub extern "C" fn $export($($p: u32),*) -> u32 {
            enter(nr::$nr, six(&[$(u64::from($p)),*]))
        }
    )*};
}

plain! {
    wasi_args_get(argv, buf) = ARGS_GET;
    wasi_args_sizes_get(count, size) = ARGS_SIZES_GET;
    wasi_environ_get(envp, buf) = ENVIRON_GET;
    wasi_environ_sizes_get(count, size) = ENVIRON_SIZES_GET;
    wasi_clock_res_get(id, out) = CLOCK_RES_GET;
    wasi_fd_close(fd) = FD_CLOSE;
    wasi_fd_datasync(fd) = FD_DATASYNC;
    wasi_fd_fdstat_get(fd, out) = FD_FDSTAT_GET;
    wasi_fd_fdstat_set_flags(fd, flags) = FD_FDSTAT_SET_FLAGS;
    wasi_fd_filestat_get(fd, out) = FD_FILESTAT_GET;
    wasi_fd_prestat_get(fd, out) = FD_PRESTAT_GET;
    wasi_fd_prestat_dir_name(fd, buf, len) = FD_PRESTAT_DIR_NAME;
    wasi_fd_read(fd, iovs, count, out) = FD_READ;
    wasi_fd_renumber(from, to) = FD_RENUMBER;
    wasi_fd_sync(fd) = FD_SYNC;
    wasi_fd_tell(fd, out) = FD_TELL;
    wasi_fd_write(fd, iovs, count, out) = FD_WRITE;
    wasi_path_create_directory(fd, path, len) = PATH_CREATE_DIRECTORY;
    wasi_path_filestat_get(fd, flags, path, len, out) = PATH_FILESTAT_GET;
    wasi_path_readlink(fd, path, len, buf, buf_len, out) = PATH_READLINK;
    wasi_path_remove_directory(fd, path, len) = PATH_REMOVE_DIRECTORY;
    wasi_path_rename(fd, old, old_len, new_fd, new, new_len) = PATH_RENAME;
    wasi_path_symlink(old, old_len, fd, new, new_len) = PATH_SYMLINK;
    wasi_path_unlink_file(fd, path, len) = PATH_UNLINK_FILE;
    wasi_poll_oneoff(input, output, count, events) = POLL_ONEOFF;
    wasi_proc_raise(signal) = PROC_RAISE;
    wasi_sched_yield() = SCHED_YIELD;
    wasi_random_get(buf, len) = RANDOM_GET;
    wasi_sock_accept(fd, flags, out) = SOCK_ACCEPT;
    wasi_sock_recv(fd, iovs, count, flags, out_len, out_flags) = SOCK_RECV;
    wasi_sock_send(fd, iovs, count, flags, out) = SOCK_SEND;
    wasi_sock_shutdown(fd, how) = SOCK_SHUTDOWN;
}

#[no_mangle]
pub extern "C" fn wasi_clock_time_get(id: u32, precision: u64, out: u32) -> u32 {
    enter(nr::CLOCK_TIME_GET, six(&[id.into(), precision, out.into()]))
}

#[no_mangle]
pub extern "C" fn wasi_fd_advise(fd: u32, offset: u64, len: u64, advice: u32) -> u32 {
    enter(nr::FD_ADVISE, six(&[fd.into(), offset, len, advice.into()]))
}

#[no_mangle]
pub extern "C" fn wasi_fd_allocate(fd: u32, offset: u64, len: u64) -> u32 {
    enter(nr::FD_ALLOCATE, six(&[fd.into(), offset, len]))
}

#[no_mangle]
pub extern "C" fn wasi_fd_fdstat_set_rights(fd: u32, base: u64, inheriting: u64) -> u32 {
    enter(
        nr::FD_FDSTAT_SET_RIGHTS,
        six(&[fd.into(), base, inheriting]),
    )
}

#[no_mangle]
pub extern "C" fn wasi_fd_filestat_set_size(fd: u32, size: u64) -> u32 {
    enter(nr::FD_FILESTAT_SET_SIZE, six(&[fd.into(), size]))
}

#[no_mangle]
pub extern "C" fn wasi_fd_filestat_set_times(fd: u32, atim: u64, mtim: u64, flags: u32) -> u32 {
    let words = six(&[fd.into(), atim, mtim, flags.into()]);
    enter(nr::FD_FILESTAT_SET_TIMES, words)
}

#[no_mangle]
pub extern "C" fn wasi_fd_pread(fd: u32, iovs: u32, count: u32, offset: u64, out: u32) -> u32 {
    let words = six(&[fd.into(), iovs.into(), count.into(), offset, out.into()]);
    enter(nr::FD_PREAD, words)
}

#[no_mangle]
pub extern "C" fn wasi_fd_pwrite(fd: u32, iovs: u32, count: u32, offset: u64, out: u32) -> u32 {
    let words = six(&[fd.into(), iovs.into(), count.into(), offset, out.into()]);
    enter(nr::FD_PWRITE, words)
}

#[no_mangle]
pub extern "C" fn wasi_fd_readdir(fd: u32, buf: u32, len: u32, cookie: u64, out: u32) -> u32 {
    let words = six(&[fd.into(), buf.into(), len.into(), cookie, out.into()]);
    enter(nr::FD_READDIR, words)
}

#[no_mangle]
pub extern "C" fn wasi_fd_seek(fd: u32, offset: u64, whence: u32, out: u32) -> u32 {
    enter(
        nr::FD_SEEK,
        six(&[fd.into(), offset, whence.into(), out.into()]),
    )
}

/// Packed as `[fd | flags << 32, path | len << 32, atim, mtim, fst_flags]`.
#[no_mangle]
pub extern "C" fn wasi_path_filestat_set_times(
    fd: u32,
    flags: u32,
    path: u32,
    len: u32,
    atim: u64,
    mtim: u64,
    fst_flags: u32,
) -> u32 {
    let words = six(&[
        pair(fd, flags),
        pair(path, len),
        atim,
        mtim,
        fst_flags.into(),
    ]);
    enter(nr::PATH_FILESTAT_SET_TIMES, words)
}

/// Packed as `[old_fd | old_flags << 32, old | old_len << 32, new_fd,
/// new | new_len << 32]`.
#[no_mangle]
pub extern "C" fn wasi_path_link(
    old_fd: u32,
    old_flags: u32,
    old: u32,
    old_len: u32,
    new_fd: u32,
    new: u32,
    new_len: u32,
) -> u32 {
    let words = six(&[
        pair(old_fd, old_flags),
        pair(old, old_len),
        new_fd.into(),
        pair(new, new_len),
    ]);
    enter(nr::PATH_LINK, words)
}

/// Packed as `[fd | dirflags << 32, path | len << 32, oflags | fdflags <<
/// 32, rights_base, rights_inheriting, out]`.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn wasi_path_open(
    fd: u32,
    dirflags: u32,
    path: u32,
    len: u32,
    oflags: u32,
    rights_base: u64,
    rights_inheriting: u64,
    fdflags: u32,
    out: u32,
) -> u32 {
    let words = [
        pair(fd, dirflags),
        pair(path, len),
        pair(oflags, fdflags),
        rights_base,
        rights_inheriting,
        out.into(),
    ];
    enter(nr::PATH_OPEN, words)
}

/// `proc_exit(code)`: the task ends inside the call, which never returns.
#[no_mangle]
pub extern "C" fn wasi_proc_exit(code: u32) {
    enter(nr::PROC_EXIT, six(&[code.into()]));
}

/// `wasi.thread-spawn(start_arg)`: a thread id, or a negative number when
/// no thread was started (always, until WA4b).
#[no_mangle]
pub extern "C" fn wasi_thread_spawn(start_arg: u32) -> u32 {
    enter(nr::THREAD_SPAWN, six(&[start_arg.into()]))
}

/// `memory.atomic.wait32` as the loader routed it (`wasmprog::waits`):
/// the address with the instruction's offset added, the expected value
/// and the timeout in nanoseconds (negative for none); the instruction's
/// answer, or -1 where it would trap (`process::linux::wasi::atomic`).
#[no_mangle]
pub extern "C" fn lazyos_atomic_wait32(addr: u64, expected: u32, timeout: u64) -> u32 {
    let words = six(&[addr, expected.into(), timeout]);
    program::call(Gate::Wasi, ATOMIC_WAIT32, words) as u32
}

/// `memory.atomic.wait64`, as [`lazyos_atomic_wait32`].
#[no_mangle]
pub extern "C" fn lazyos_atomic_wait64(addr: u64, expected: u64, timeout: u64) -> u32 {
    let words = six(&[addr, expected, timeout]);
    program::call(Gate::Wasi, ATOMIC_WAIT64, words) as u32
}

/// `memory.atomic.notify`: the waiters woken, or -1 where it would trap.
#[no_mangle]
pub extern "C" fn lazyos_atomic_notify(addr: u64, count: u32) -> u32 {
    program::call(Gate::Wasi, ATOMIC_NOTIFY, six(&[addr, count.into()])) as u32
}

/// `memory.grow` as the loader routed it (`wasmprog::waits::GROW`): the
/// pages to add; the memory's old size in pages, or -1 when the growth
/// was refused (`process::linux::wasi::grow`).
#[no_mangle]
pub extern "C" fn lazyos_memory_grow(pages: u32) -> u32 {
    program::call(Gate::Wasi, MEMORY_GROW, six(&[pages.into()])) as u32
}
