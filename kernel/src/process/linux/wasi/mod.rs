//! The `std` personality on WebAssembly: WASI preview 1 (stage WA4a,
//! docs/arch-abstraction-plan.md 5.3).
//!
//! A program built for `wasm32-wasip1-threads` imports the preview 1
//! functions (`libs/wasiabi` lists them with their types); the host binds
//! each to the kernel export of the same name (`arch::wasm::wasi`), which
//! packs its parameters into the six argument words of a syscall frame
//! (the packing is written beside each export) and enters the same gate as
//! a native call, ending here with the function's number in `wasiabi`'s
//! table. Each function returns a WASI errno and writes its results
//! through the program's pointers; every pointer, length and count is the
//! program's and is checked by the copy seams (`user_ptr`) or bounded here
//! before anything is allocated.
//!
//! The work is the Linux personality's: a WASI descriptor is a task
//! descriptor, a file opened through `path_open` is opened by the same
//! code as `openat` (`super::path`), with the task's own credential and
//! label, and the errno is translated (`wasiabi::errno`). What WASI adds
//! is its capability model: a path is always relative to a directory
//! descriptor and never leaves it ([`paths`]), and the directories a
//! program starts with are the preopens its spawner named
//! (`process::preopens`, opened at the first call by [`preopen`]).

mod args;
mod atomic;
mod clock;
mod dir;
mod fdio;
mod fds;
mod grow;
mod paths;
mod poll;
mod preopen;
mod thread;
mod user;

#[cfg(lazyos_tests)]
pub(crate) use atomic::parks as atomic_parks;
pub(crate) use atomic::{
    NOTIFY as ATOMIC_NOTIFY, WAIT32 as ATOMIC_WAIT32, WAIT64 as ATOMIC_WAIT64,
};
#[cfg(lazyos_tests)]
pub(crate) use clock::random_turns;
#[cfg(lazyos_tests)]
pub(crate) use dir::{held_max_for_test as readdir_held_max, WINDOW_MAX as READDIR_WINDOW};
pub(crate) use grow::GROW as MEMORY_GROW;
pub(crate) use preopen::forget as forget_preopens;
#[cfg(lazyos_tests)]
pub(crate) use preopen::live_count as preopens_open;
pub(crate) use thread::exit_process;

use crate::arch::trap::TrapFrame;
use crate::task;
use wasiabi::errno::{self as errno, linux_result};
use wasiabi::nr;

/// A WASI function's outcome: its results written, or its errno.
type Ret = Result<(), u16>;

/// The tag a WASI call is recorded under (`irqoff`, `LAST_SYSCALL`,
/// perf); its number stays below `wasiabi::FUNCS.len()`.
const WASI_TAG: u64 = crate::latency::irqoff::WASI;

/// One WASI call, from the gate (`arch::wasm::gates::wasm_wasi_gate`), with
/// the work every syscall does around it (`process::gate::dispatch`).
pub(crate) fn dispatch(frame: &TrapFrame) {
    let probe = super::slow::begin();
    let nr = frame.syscall_nr();
    crate::latency::irqoff::enter_wasi(nr);
    task::reclaim_pending();
    crate::dev::intx::service();
    crate::latency::window::poll_point();
    crate::process::gate::LAST_SYSCALL.store(WASI_TAG | nr, core::sync::atomic::Ordering::Relaxed);
    crate::perf::syscall_entry(WASI_TAG | nr);
    task::signal::deliver_native_before_call();
    let a = [
        frame.arg(0),
        frame.arg(1),
        frame.arg(2),
        frame.arg(3),
        frame.arg(4),
        frame.arg(5),
    ];
    if !is_wasi() {
        // Only a WASI module's imports are bound to these exports; a native
        // program cannot get here, and is refused if it ever does.
        frame.set_ret(u64::from(errno::NOSYS));
    } else {
        if nr == nr::PROC_EXIT {
            // The whole program ends, every thread of it.
            exit_process(a[0] & 0xffff_ffff);
        }
        preopen::open_pending();
        frame.set_ret(call(nr, a));
    }
    crate::fs::flusher::deferred_service();
    task::irqwork::at_syscall_exit();
    task::signal::deliver_native();
    crate::latency::irqoff::exit();
    crate::perf::syscall_exit();
    super::slow::end(probe, "wasi", nr, [a[0], a[1], a[2]]);
    task::syscall_return_point();
}

/// Whether the current task runs a WASI program.
fn is_wasi() -> bool {
    let space = crate::arch::aspace::loaded();
    crate::arch::aspace::program_kind(space) == Some(wasmprog::Kind::Wasi)
}

/// Function `nr` with its words: the value the program's import returns.
fn call(nr: u64, a: [u64; 6]) -> u64 {
    if nr == nr::THREAD_SPAWN {
        return thread::spawn(a[0]);
    }
    if atomic::is_atomic(nr) {
        return atomic::call(nr, a);
    }
    if nr == grow::GROW {
        return grow::call(a[0]);
    }
    let ret = table(nr, a);
    u64::from(match ret {
        Ok(()) => errno::SUCCESS,
        Err(code) => code,
    })
}

/// The low and high 32 bits of a packed word.
fn halves(word: u64) -> (u64, u64) {
    (word & 0xffff_ffff, word >> 32)
}

/// The routing table (the packing of each function's words is its
/// export's, `arch::wasm::wasi`).
fn table(nr: u64, a: [u64; 6]) -> Ret {
    match nr {
        nr::ARGS_GET => args::get(args::Which::Argv, a[0], a[1]),
        nr::ARGS_SIZES_GET => args::sizes(args::Which::Argv, a[0], a[1]),
        nr::ENVIRON_GET => args::get(args::Which::Envp, a[0], a[1]),
        nr::ENVIRON_SIZES_GET => args::sizes(args::Which::Envp, a[0], a[1]),
        nr::CLOCK_RES_GET => clock::res_get(a[0], a[1]),
        nr::CLOCK_TIME_GET => clock::time_get(a[0], a[2]),
        nr::FD_ADVISE => fds::advise(a[0]),
        nr::FD_ALLOCATE => fds::allocate(a[0], a[1], a[2]),
        nr::FD_CLOSE => fds::close(a[0]),
        nr::FD_DATASYNC | nr::FD_SYNC => fds::sync(a[0]),
        nr::FD_FDSTAT_GET => fds::fdstat_get(a[0], a[1]),
        nr::FD_FDSTAT_SET_FLAGS => fds::set_flags(a[0], a[1]),
        nr::FD_FILESTAT_GET => fds::filestat_get(a[0], a[1]),
        nr::FD_FILESTAT_SET_SIZE => fds::set_size(a[0], a[1]),
        nr::FD_PREAD => fdio::pread(a[0], a[1], a[2], a[3], a[4]),
        nr::FD_PRESTAT_GET => preopen::prestat_get(a[0], a[1]),
        nr::FD_PRESTAT_DIR_NAME => preopen::dir_name(a[0], a[1], a[2]),
        nr::FD_PWRITE => fdio::pwrite(a[0], a[1], a[2], a[3], a[4]),
        nr::FD_READ => fdio::read(a[0], a[1], a[2], a[3]),
        nr::FD_READDIR => dir::readdir(a[0], a[1], a[2], a[3], a[4]),
        nr::FD_RENUMBER => fds::renumber(a[0], a[1]),
        nr::FD_SEEK => fds::seek(a[0], a[1], a[2], a[3]),
        nr::FD_TELL => fds::seek(a[0], 0, u64::from(wasiabi::whence::CUR), a[1]),
        nr::FD_WRITE => fdio::write(a[0], a[1], a[2], a[3]),
        nr::PATH_CREATE_DIRECTORY => paths::create_directory(a[0], a[1], a[2]),
        nr::PATH_FILESTAT_GET => paths::filestat_get(a[0], a[2], a[3], a[4]),
        nr::PATH_OPEN => paths::open(a),
        nr::PATH_READLINK => paths::readlink(a[0], a[1], a[2]),
        nr::PATH_REMOVE_DIRECTORY => paths::remove(a[0], a[1], a[2], true),
        nr::PATH_RENAME => paths::rename(a),
        nr::PATH_UNLINK_FILE => paths::remove(a[0], a[1], a[2], false),
        nr::POLL_ONEOFF => poll::poll_oneoff(a[0], a[1], a[2], a[3]),
        nr::RANDOM_GET => clock::random_get(a[0], a[1]),
        nr::SCHED_YIELD => {
            task::switch::yield_now();
            Ok(())
        }
        // Rights are advisory here (the identity is the boundary), so a
        // request to narrow them is refused rather than pretended.
        nr::FD_FDSTAT_SET_RIGHTS => Err(errno::NOTSUP),
        // A WASI path follows no symbolic link and makes none, times are set by
        // `utimensat` only, hard links and sockets come later.
        nr::FD_FILESTAT_SET_TIMES
        | nr::PATH_FILESTAT_SET_TIMES
        | nr::PATH_LINK
        | nr::PATH_SYMLINK
        | nr::SOCK_ACCEPT
        | nr::SOCK_RECV
        | nr::SOCK_SEND
        | nr::SOCK_SHUTDOWN => Err(errno::NOTSUP),
        // `proc_raise` is gone from later WASI; signals are the kernel's.
        _ => Err(errno::NOSYS),
    }
}

/// A Linux handler's value as a WASI result.
fn linux(ret: u64) -> Result<u64, u16> {
    linux_result(ret)
}

/// WASI's errno for a Linux handler's error value (a negative errno as
/// the handlers return it); `IO` for anything else.
fn lerr(ret: u64) -> u16 {
    linux_result(ret).err().unwrap_or(errno::IO)
}
