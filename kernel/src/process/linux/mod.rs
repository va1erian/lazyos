//! The Linux personality: loading ELF programs and the syscall dispatch.
//!
//! Only the subset `std`/musl need to reach `main` is implemented; everything
//! else is logged as `ENOSYS` (see `tools/abi/coverage.py`).
//!
//! The syscall surface is split by family into sibling modules: [`elf`] loads
//! the initial image and start stack, [`io`] is `read`/`write`/`poll`,
//! [`mem`] the `mmap` family, [`fd`] the descriptor table and its metadata,
//! [`cwd`] the working directory and the one path resolver, [`path`] and
//! [`pathops`] the VFS lookup and the naming syscalls (`open`,
//! `mkdir`, `rename`, ...), [`attr`] `chmod`/`chown`/`utimensat` and their
//! variants, [`stat`] the `stat` family, [`time`] clocks and
//! sleeping, [`misc`] odds and ends (`ioctl`, `uname`, ...; `arch_prctl` is
//! the CPU backend's, in [`abi`]),
//! [`pipes`] and [`socket`] IPC endpoints, [`epoll`] readiness polling and
//! `eventfd`, [`futex`] the wait/wake primitive, [`sig`] signals, and
//! [`procctl`] process/thread lifecycle and process-group syscalls.
//! [`errno`], [`flags`] and [`uaccess`] hold the small pieces shared across
//! several of them. What is specific to the CPU's Linux (the syscall
//! numbers, the structures laid out differently, the signal frame) is the
//! backend in [`abi`]; this file runs the work around every call
//! ([`linux_dispatch`]: tracing, signals on the way out) and re-exports the
//! few items other kernel code needs by name.

use core::sync::atomic::{AtomicBool, Ordering};

use crate::task;

use abi::syscall_name;

pub(crate) mod abi;
mod attr;
mod clocks;
mod creds;
mod cwd;
mod dents;
mod dirstream;
mod elf;
pub(crate) mod enosys;
mod epoll;
mod errno;
mod etcfs;
mod etcmap;
mod exepath;
mod extra;
mod fd;
mod filecopy;
mod filerw;
mod filesys;
mod flags;
pub(crate) mod futex;
mod futex_queue;
mod inet;
mod inotify;
mod io;
#[cfg(lazyos_tests)]
pub(crate) use io::asks_for_position;
mod fifos;
mod iov;
mod jobctl;
mod libpath;
mod links;
mod locks;
mod mem;
mod memfd;
mod memlock;
mod misc;
mod mmapfile;
mod mmapvfs;
mod mqueue;
mod mremap;
mod msgio;
pub(crate) mod native;
mod overcommit;
mod path;
mod pathops;
mod pipes;
mod procattr;
mod procctl;
mod procfs;
mod procinfo;
mod procpid;
mod resources;
pub mod robust;
mod schedattr;
mod schedcalls;
pub(crate) mod scheduling;
mod select;
pub(crate) mod shebang;

/// `/etc/passwd` rendered from a LazyOS account file (the compat suite).
#[cfg(lazyos_tests)]
pub fn render_passwd_for_test(source: &str) -> alloc::string::String {
    etcfs::render_passwd(source)
}

/// `/etc/group` rendered from a LazyOS account file and group view (the
/// compat suite).
#[cfg(lazyos_tests)]
pub fn render_group_for_test(source: &str, groups: &str) -> alloc::string::String {
    etcfs::render_group(source, groups)
}

/// The robust-list walk a thread's exit runs (the compat suite).
#[cfg(lazyos_tests)]
pub fn robust_exit_for_test() {
    robust::release_own();
}

/// Advisory locks still held (the compat suite's leak check).
#[cfg(lazyos_tests)]
pub fn locks_held_for_test() -> usize {
    locks::held_for_test()
}

/// The errno `execve` reports for a loader `reason`, for the loader suite.
#[cfg(lazyos_tests)]
pub fn load_errno_for_test(reason: &'static str) -> u64 {
    elf::classify(reason).errno()
}

/// `struct stat` as `fstat` writes it for these attributes, at `buf` (the
/// x86-64 ABI golden test, `tests/x86_64/abi_golden`).
#[cfg(lazyos_tests)]
pub fn fill_stat_for_test(
    buf: u64,
    ids: (u64, u32, u32, u32),
    size: u64,
    nlink: u32,
    times: [i64; 3],
) {
    let (ino, mode, uid, gid) = ids;
    let [atime, mtime, ctime] = times;
    let times = crate::fs::vfs::Times {
        atime,
        mtime,
        ctime,
    };
    let attrs = stat::Attrs {
        mode,
        size,
        ino,
        uid,
        gid,
        times,
        nlink,
    };
    abi::fill_stat(buf, &attrs);
}

/// A fabricated `/proc` file's bytes, for the mount suite.
#[cfg(lazyos_tests)]
pub fn proc_file_for_test(path: &str) -> Option<alloc::vec::Vec<u8>> {
    procfs::contents(path)
}
mod scatter;
mod scm;
mod sendfile;
mod sig;
mod siginfo;
pub(crate) mod slow;
mod socket;
mod sockopt;
mod stat;
mod statx;
mod sysv;
mod time;
mod timers;
mod tty;
mod uaccess;
mod vfsfd;
mod wait;
#[cfg(target_arch = "wasm32")]
pub(crate) mod wasi;
mod xattr;

pub use elf::{load_image, nul_terminated};
#[cfg(lazyos_tests)]
pub use elf::{LoadError, Started, INTERP_BASE, PIE_BASE};
pub(crate) use native::{read_redirected, write_redirected};
// Only the `#[cfg(lazyos_tests)]` harness (`kernel/src/tests.rs`) reaches this
// through the `process::linux::` path; a normal build never does, hence the
// otherwise-unused-import warning this silences.
#[allow(unused_imports)]
pub use fd::close_cloexec_fds;
/// Descriptor 0 becomes `/dev/null` for an image that starts confined (`ipc::confine`).
pub use fd::null_stdin;
pub use misc::{HOST_NAME, OS_TYPE, RELEASE};

/// Resolve an executable for a `spawnv` of a Linux-personality program: the
/// named file, `/system/bin/<base>`, or a BusyBox applet alias, opened for
/// streaming. `None` when no such entry exists. `process::spawnv` uses this so
/// a Linux spawn of `sh` reaches the BusyBox multiplexer as `argv[0] = "sh"`
/// (issue #254).
pub fn open_executable(path: &str) -> Option<crate::process::image::VfsFile> {
    path::open_executable(path).ok()
}

/// The absolute path of the file [`open_executable`] opens for `path` (the
/// program itself, the `/system/bin` one an applet name stands for, or
/// BusyBox): what `/proc/self/exe` names, as `execve` records it.
pub fn exe_path(path: &str) -> alloc::string::String {
    path::real_exe_path(path)
}

/// [`open_executable`]'s whole file, for the suite's resolution tests.
#[cfg(lazyos_tests)]
pub fn load_executable(path: &str) -> Option<alloc::vec::Vec<u8>> {
    use crate::process::image::Image;
    let file = open_executable(path)?;
    let mut bytes = alloc::vec![0u8; file.len() as usize];
    file.read_exact_at(0, &mut bytes).ok()?;
    Some(bytes)
}

// User memory layout for Linux tasks: see `crate::process::layout`.
#[cfg_attr(not(lazyos_tests), allow(unused_imports))]
pub use crate::process::layout::STACK_TOP;
pub use crate::process::layout::{MMAP_BASE, MMAP_LIMIT};
/// Upper bound of the `brk` region: the start of the mmap area.
pub const BRK_LIMIT: u64 = MMAP_BASE;
/// The break an address space starts with when nothing was loaded into it
/// (the test suite's scratch spaces); a loaded image's break starts right
/// after its highest segment instead (`elf::load_image`).
#[cfg_attr(not(lazyos_tests), allow(dead_code))]
pub const BRK_BASE: u64 = 0x0100_0000;
#[cfg_attr(not(lazyos_tests), allow(unused_imports))]
pub use elf::stack_size;

/// Syscall numbers we have dispatched at least once (for the coverage report).
static SYSCALL_SEEN: [AtomicBool; 512] = [const { AtomicBool::new(false) }; 512];

/// Announce each syscall number the first time it is dispatched, and any that
/// are unimplemented, so `tools/abi/coverage.py` can report what was used.
fn trace_syscall(nr: u64) {
    let index = nr as usize;
    if index < SYSCALL_SEEN.len() && !SYSCALL_SEEN[index].swap(true, Ordering::Relaxed) {
        crate::serial_println!("SYSCALL_USED {} {}", nr, syscall_name(nr));
    }
}

/// Test-harness entry into the syscall dispatcher (issue #62), compiled only
/// with `LAZYOS_TESTS=1`.
#[cfg(lazyos_tests)]
pub fn dispatch_for_test(nr: u64, a1: u64, a2: u64, a3: u64) -> u64 {
    dispatch_args_for_test(nr, a1, a2, a3, 0)
}

/// [`dispatch_for_test`] with a fourth argument (`socketpair`'s `sv`).
#[cfg(lazyos_tests)]
pub fn dispatch_args_for_test(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64) -> u64 {
    dispatch_args5_for_test(nr, a1, a2, a3, a4, 0)
}

/// [`dispatch_for_test`] with five arguments (`mremap`'s `new_address`).
///
/// The real `int 0x80` gate is an interrupt gate, so a syscall body always
/// starts with interrupts disabled (`sys_read_char`'s and `exit`'s own
/// `enable()` calls exist precisely because of that guarantee); a blocking
/// body such as `sys_clock_nanosleep` relies on it too, to keep `park`'s
/// register-then-block sequence atomic against the timer (see
/// `task::wait::WaitQueue::wait`), and `enable_and_hlt` leaves interrupts
/// enabled once it returns (real hardware restores the caller's flags via
/// `iretq`, which this harness entry has no equivalent of). The rest of the
/// kernel test suite runs with interrupts off between the narrow windows
/// that explicitly enable them, so calling `linux_dispatch` as a plain
/// function - without a gate to save and restore that state - would leave
/// every later test preempted by a real, unexpected timer tick if we did not
/// force it back off here.
#[cfg(lazyos_tests)]
pub fn dispatch_args5_for_test(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> u64 {
    dispatch_args6_for_test(nr, [a1, a2, a3, a4, a5, 0])
}

/// [`dispatch_for_test`] with all six argument registers (`preadv2`'s flags).
#[cfg(lazyos_tests)]
pub fn dispatch_args6_for_test(nr: u64, args: [u64; 6]) -> u64 {
    crate::arch::irq::disable();
    let [a1, a2, a3, a4, a5, a6] = args;
    let result = linux_dispatch(nr, a1, a2, a3, a4, a5, a6);
    crate::arch::irq::disable();
    result
}

/// The `syscall` stub's call (`arch::trap::syscall`): a `syscall` always comes from
/// ring 3, so it takes the entry lock (`sync::entry`; the return hook,
/// `task::preempt`'s `linux_syscall_return`, drops it), then dispatches. The
/// suite's direct calls into [`linux_dispatch`] run under the harness's hold.
#[no_mangle]
extern "C" fn linux_dispatch_gate(
    nr: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    a6: u64,
) -> u64 {
    crate::sync::entry::enter_user();
    linux_dispatch(nr, a1, a2, a3, a4, a5, a6)
}

/// Syscall dispatch, called from `arch::trap::syscall` with the number and the six
/// argument registers; the backend's table ([`abi::dispatch`]) picks the
/// handler.
#[no_mangle]
extern "C" fn linux_dispatch(nr: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64, a6: u64) -> u64 {
    // Finished parentless tasks (threads) were flagged by the scheduler and are
    // reclaimed here, on entry to a syscall: the current task holds no heap
    // lock, so dropping their buffers cannot deadlock (issue #133). Interrupts
    // are off inside the gate.
    crate::latency::irqoff::enter_linux(nr);
    task::reclaim_pending();
    super::gate::LAST_SYSCALL.store(nr, core::sync::atomic::Ordering::Relaxed);
    crate::perf::syscall_entry(nr);
    trace_syscall(nr);
    let probe = slow::begin();
    let args = [a1, a2, a3, a4, a5, a6];
    let result = abi::dispatch(nr, args);
    // Kept for the fatal-fault report (issue #375): the last few syscalls tell
    // a wild jump's story better than the faulting `rip` alone.
    task::trace::record_syscall(task::current(), nr, a1, result);
    // Deliver pending unblocked signals on the way back to ring 3. The result
    // recorded in the signal frame is `rax` after `rt_sigreturn`, so an
    // interrupted syscall resumes as `-EINTR`, or is issued again when the
    // handler asked for `SA_RESTART` and the call is one Linux restarts.
    // No mount table is held here: a provider volume's due commit (#940),
    // before signals, so one that arrived meanwhile is acted on now.
    crate::fs::flusher::deferred_service();
    // Interrupt work latched in this call's windows runs now, inside the
    // call's interrupts-off span and before signals, so a timer signal it
    // posts is delivered on this return (as the native gate does).
    task::irqwork::at_syscall_exit();
    extra::raise_sigpipe(nr, args, result);
    let restart = abi::restartable(nr).then_some(nr);
    let result = task::signal::deliver_linux_restartable(result, restart);
    crate::latency::irqoff::exit();
    crate::perf::syscall_exit();
    slow::end(probe, "linux", nr, [a1, a2, a3]);
    result
}

/// [`abi::restartable`], for the console-read signal tests.
#[cfg(lazyos_tests)]
pub fn restartable_for_test(nr: u64) -> bool {
    abi::restartable(nr)
}

/// A call without the signal delivery that ends it, which needs a user frame
/// (suite only).
#[cfg(lazyos_tests)]
pub fn undelivered_for_test(nr: u64, args: [u64; 6]) -> u64 {
    abi::dispatch(nr, args)
}

/// An absolute `CLOCK_REALTIME` sleep without the signal delivery that ends a
/// system call, which needs a user frame (suite only).
#[cfg(lazyos_tests)]
pub fn realtime_sleep_for_test(sec: u64, nsec: u64) -> u64 {
    time::sleep_until_realtime(sec, nsec)
}
