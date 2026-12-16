//! Handlers the syscall table (`abi`) reaches that belong to no family:
//! `pause`, `getcpu`, and the `SIGPIPE` a failed write raises on the way
//! out of the call.

use crate::task;

use super::errno::{err, EFAULT, EINTR};

/// `pause()`: sleep until a signal is delivered.
pub(super) fn sys_pause() -> u64 {
    loop {
        if task::wait_signal() == task::WakeReason::Interrupted
            && task::signal::wait_interrupted(task::current())
        {
            break;
        }
    }
    err(EINTR)
}

/// `getcpu(cpu, node)`: there is one CPU and one node.
pub(super) fn sys_getcpu(cpu: u64, node: u64) -> u64 {
    for ptr in [cpu, node] {
        if ptr != 0 && crate::user_ptr::try_write::<u32>(ptr, 0).is_err() {
            return err(EFAULT);
        }
    }
    0
}

/// `SIGPIPE` for a write that found no reader (`-EPIPE`), as Linux raises it,
/// unless a send asked for `MSG_NOSIGNAL`. The signal is delivered on the way
/// out of this same syscall: its default ends the process, a program that
/// ignores it (Rust's `std` does) just sees `EPIPE`.
pub(super) fn raise_sigpipe(nr: u64, a: [u64; 6], result: u64) {
    const EPIPE: u64 = (-32i64) as u64;
    const MSG_NOSIGNAL: u64 = 0x4000;
    if result != EPIPE {
        return;
    }
    let Some(flags) = super::abi::send_flags(nr, a) else {
        return;
    };
    if flags & MSG_NOSIGNAL != 0 {
        return;
    }
    let me = task::current();
    let _ = task::signal::send_tid(
        me,
        me,
        task::signal::SIGPIPE,
        task::signal::SigInfo::kernel(),
    );
}
