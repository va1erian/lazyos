//! `wasi.thread-spawn(start_arg)` (stage WA4b): a thread of a WASI
//! program is a task of its process, as a Linux `clone` thread is: the
//! same address space (the program's one shared memory), the descriptor
//! table and directory shared, the creator's credential, label, class and
//! signal mask. Its Worker instantiates the program's module on that
//! memory and calls `wasi_thread_start(tid, start_arg)`
//! (`arch::wasm::program`); `start_arg` is what wasi-libc passed, the
//! thread's start block (its stack and entry), which the kernel only
//! carries: it rides in the new context's stack-pointer word, which a
//! WebAssembly context has no other use for.
//!
//! The answer is the thread's id (its task slot, which is what a Linux
//! `clone` returns too), or a negative errno: `AGAIN` when no task slot
//! is free, as `pthread_create`'s `EAGAIN`.

use crate::task::{self, ThreadShare};
use tracefmt::Channel;
use wasiabi::errno;

/// The largest thread id wasi-threads allows: every task slot is one.
const MAX_TID: usize = 0x1fff_ffff;
const _: () = assert!(task::MAX_TASKS <= MAX_TID);

/// Start a thread of the current task's program at `start_arg`.
pub(super) fn spawn(start_arg: u64) -> u64 {
    if !crate::arch::aspace::program_threads(crate::arch::aspace::loaded()) {
        // A module without `wasi_thread_start` has no entry to start one at.
        return refused(errno::NOSYS);
    }
    let share = ThreadShare {
        files: true,
        fs: true,
    };
    task::reclaim_pending();
    match task::spawn_thread_sharing("wasi-thread", start_arg, 0, 0, share) {
        Ok(slot) => {
            // Its Worker runs the module this one compiled, on this memory;
            // a thread of the program from now, before it first runs.
            crate::arch::exec::adopt_thread(slot, crate::arch::aspace::loaded());
            crate::platform::host::share_program(slot);
            slot as u64
        }
        Err(why) => {
            crate::trace::fail!(
                Channel::Proc,
                "WASI",
                "task={} thread refused: {why}",
                task::current()
            );
            refused(errno::AGAIN)
        }
    }
}

/// `-code` as the import's `i32`.
fn refused(code: u16) -> u64 {
    u64::from((-i32::from(code)) as u32)
}

/// End the current program, every thread of it, with `status`
/// (`proc_exit`, or `_start` returning); never returns.
pub(crate) fn exit_process(status: u64) -> ! {
    // No thread of a WASI program has a `clear_child_tid` word: its
    // joiners wait on words of their own (wasi-libc's), woken as the
    // threads end, or not at all once the process is gone.
    let _ = task::exit_thread_group(status);
    task::exit_cpu()
}
