//! Signal syscalls (issue #60): `rt_sigaction`, `rt_sigprocmask`,
//! `rt_sigreturn`, `rt_sigpending`, `sigaltstack`, `kill`, `tkill`, and
//! `tgkill`. The actual disposition table, pending/blocked masks, and delivery
//! onto the user stack live in [`crate::task::signal`]; this module is only the
//! ABI-facing encode/decode of its types plus the three ways to target a signal
//! at a pid, a tid, or a `(tgid, tid)` pair. The mask and the alternate stack
//! are the calling *thread's*, `tkill`/`tgkill` queue on one thread, and
//! `kill` on the process (issue #772).

use crate::task;
use crate::task::signal::{self, Disposition, SignalError};
use crate::user_ptr;

use super::errno::{err, EAGAIN, EFAULT, EINTR, EINVAL, EPERM, ESRCH};
use super::uaccess::{read_u32, read_u64, write_u32, write_u64};

/// The result of a call that sends a signal.
pub(super) fn answer(sent: Result<(), SignalError>) -> u64 {
    sent.map_or_else(signal_err, |()| 0)
}

/// Map a signal-layer failure to its Linux errno.
fn signal_err(error: SignalError) -> u64 {
    match error {
        SignalError::NoSuchProcess => err(ESRCH),
        SignalError::NotPermitted => err(EPERM),
        SignalError::Invalid => err(EINVAL),
        SignalError::Full => err(EAGAIN),
    }
}

/// Kernel `struct sigaction` <-> [`Disposition`]. The layout musl passes is
/// `{ handler, flags, restorer, mask }` (32 bytes on x86_64).
fn disposition_to_kernel(disposition: Disposition) -> (u64, u64, u64, u64) {
    match disposition {
        Disposition::Default => (signal::SIG_DFL, 0, 0, 0),
        Disposition::Ignore => (signal::SIG_IGN, 0, 0, 0),
        Disposition::Handler {
            handler,
            flags,
            restorer,
            mask,
        } => (handler, flags, restorer, mask),
    }
}

/// `rt_sigaction(sig, act, oldact, sigsetsize)`. `SIGKILL`/`SIGSTOP` are
/// refused with `EINVAL`, like Linux: they cannot be caught or ignored.
pub(super) fn sys_rt_sigaction(sig: u64, act: u64, oldact: u64, sigsetsize: u64) -> u64 {
    if sig == 0 || sig as usize >= signal::NSIG {
        return err(EINVAL);
    }
    if sigsetsize != 0 && sigsetsize != 8 {
        return err(EINVAL);
    }
    let me = task::current();
    let sig = sig as u8;
    if oldact != 0 {
        let (handler, flags, restorer, mask) = disposition_to_kernel(signal::action(me, sig));
        write_u64(oldact, handler);
        write_u64(user_ptr::at(oldact, 8), flags);
        write_u64(user_ptr::at(oldact, 16), restorer);
        write_u64(user_ptr::at(oldact, 24), mask);
    }
    if act != 0 {
        let handler = read_u64(act);
        let flags = read_u64(user_ptr::at(act, 8));
        let restorer = read_u64(user_ptr::at(act, 16));
        let mask = read_u64(user_ptr::at(act, 24));
        let disposition = match handler {
            signal::SIG_DFL => Disposition::Default,
            signal::SIG_IGN => Disposition::Ignore,
            handler => Disposition::Handler {
                handler,
                flags,
                restorer,
                // `SIGKILL`/`SIGSTOP` are never blockable, so they can never
                // be part of a handler mask either.
                mask: mask & !signal::UNCATCHABLE,
            },
        };
        if let Err(error) = signal::set_action(me, sig, disposition) {
            return signal_err(error);
        }
    }
    0
}

/// `rt_sigprocmask(how, set, oldset, sigsetsize)`. `SIGKILL`/`SIGSTOP` bits are
/// silently discarded: POSIX says attempts to block them are ignored.
pub(super) fn sys_rt_sigprocmask(how: u64, set: u64, oldset: u64, sigsetsize: u64) -> u64 {
    if sigsetsize != 0 && sigsetsize != 8 {
        return err(EINVAL);
    }
    let me = task::current();
    let current = signal::blocked(me);
    if set == 0 {
        if oldset != 0 {
            write_u64(oldset, current);
        }
        return 0;
    }
    if how != signal::SIG_BLOCK && how != signal::SIG_UNBLOCK && how != signal::SIG_SETMASK {
        return err(EINVAL);
    }
    if oldset != 0 {
        write_u64(oldset, current);
    }
    let requested = read_u64(set);
    let next = match how {
        signal::SIG_BLOCK => current | requested,
        signal::SIG_UNBLOCK => current & !requested,
        signal::SIG_SETMASK => requested,
        _ => return err(EINVAL),
    };
    signal::set_blocked(me, next);
    0
}

/// `rt_sigpending(set, sigsetsize)`: the signals raised while blocked that
/// wait for the calling thread, its own and its process's.
pub(super) fn sys_rt_sigpending(set: u64, sigsetsize: u64) -> u64 {
    if sigsetsize != 8 {
        return err(EINVAL);
    }
    let pending = signal::pending_blocked(task::current());
    if crate::user_ptr::try_write::<u64>(set, pending).is_err() {
        return err(EFAULT);
    }
    0
}

/// `rt_sigsuspend(mask, sigsetsize)`: install `mask` as the blocked set, park
/// until a signal it lets through arrives, and fail with `-EINTR` once that
/// signal has been delivered. The mask that was in force is restored when the
/// handler returns (`rt_sigreturn`), or immediately when no handler runs.
/// BusyBox `sh`'s `wait` builtin uses this to sleep until `SIGCHLD`.
pub(super) fn sys_rt_sigsuspend(set: u64, sigsetsize: u64) -> u64 {
    if sigsetsize != 8 {
        return err(EINVAL);
    }
    let me = task::current();
    // A bad mask pointer must fail, not read as an empty mask.
    let Ok(mask) = crate::user_ptr::try_read::<u64>(set) else {
        return err(EFAULT);
    };
    signal::suspend_begin(me, mask);
    // The syscall runs with interrupts off, so a signal cannot slip in between
    // this check and the park: a pending one is seen here, a later one wakes
    // the park with `Interrupted`.
    while !signal::suspend_wake_ready(me) {
        if task::wait_signal() == task::WakeReason::Interrupted {
            break;
        }
    }
    err(EINTR)
}

/// `rt_sigreturn()`: the restorer (`__restore_rt`) issues this syscall with RSP
/// just past the `pretcode` slot of the frame `deliver_linux` built. Restore
/// the interrupted registers from the `ucontext_t` and make `sysretq` land
/// there, returning the frame's `rax`. The frame is user-controlled, so a
/// forged one (non-user `rip`/`rsp`) kills the task with `SIGSEGV` instead of
/// reaching `sysretq` (#221); the flags are sanitised on the way out.
pub(super) fn sys_rt_sigreturn() -> u64 {
    let user_rsp = crate::arch::trap::syscall::user_sp();
    let Some((regs, mask)) = signal::restore_frame(user_rsp) else {
        signal::die_with_segv();
    };
    // The interrupted x87/SSE state is part of the frame too; a forged image
    // kills the task like a forged register set.
    if signal::harden::restore_fpstate(user_rsp).is_none() {
        signal::die_with_segv();
    }
    signal::set_blocked(task::current(), mask);
    signal::returned_to(task::current(), regs.sp());
    crate::arch::trap::syscall::set_context(&regs);
    regs.ret()
}

/// `sigaltstack(ss, old_ss)`: install/disable/report the alternate signal
/// stack. The frame lands there when the action carries `SA_ONSTACK`.
pub(super) fn sys_sigaltstack(ss: u64, old_ss: u64) -> u64 {
    let me = task::current();
    if old_ss != 0 {
        let current = signal::altstack(me);
        write_u64(old_ss, current.sp);
        write_u32(
            user_ptr::at(old_ss, 8),
            if current.enabled {
                0
            } else {
                signal::SS_DISABLE
            },
        );
        write_u64(user_ptr::at(old_ss, 16), current.size);
    }
    if ss != 0 {
        let sp = read_u64(ss);
        let flags = read_u32(user_ptr::at(ss, 8));
        let size = read_u64(user_ptr::at(ss, 16));
        if flags & signal::SS_ONSTACK != 0 {
            return err(EINVAL); // cannot set a stack marked as in use
        }
        let stack = if flags & signal::SS_DISABLE != 0 {
            signal::AltStack::DISABLED
        } else {
            signal::AltStack {
                sp,
                size,
                enabled: true,
            }
        };
        if let Err(error) = signal::set_altstack(me, stack) {
            return signal_err(error);
        }
    }
    0
}

/// The signal number of a `kill`-family argument, a C `int`: 0 (a probe) or a
/// real signal. Narrowing it unchecked would turn 256 + 9 into `SIGKILL`.
pub(super) fn signal_number(sig: u64) -> Option<u8> {
    u8::try_from(sig as u32)
        .ok()
        .filter(|&sig| usize::from(sig) < signal::NSIG)
}

/// `kill(pid, sig)`: pid > 0 targets one process, 0 the caller's process
/// group, -1 everyone but init, and pid < -1 the group `-pid`.
pub(super) fn sys_kill(pid: u64, sig: u64) -> u64 {
    let Some(sig) = signal_number(sig) else {
        return err(EINVAL);
    };
    let me = task::current();
    let info = signal::SigInfo::sender(signal::SI_USER);
    answer(signal::kill(me, pid as i64, sig, info))
}

/// `tkill(tid, sig)`: send to one thread; it alone takes the signal.
pub(super) fn sys_tkill(tid: u64, sig: u64) -> u64 {
    let Some(sig) = signal_number(sig) else {
        return err(EINVAL);
    };
    // An `int`, as every id.
    let tid = tid as u32 as i32;
    if tid <= 0 {
        return err(EINVAL);
    }
    let me = task::current();
    let info = signal::SigInfo::sender(signal::SI_TKILL);
    match signal::send_tid(me, tid as usize, sig, info) {
        Ok(()) => {
            // Signal 0 only probes the thread; it sends nothing.
            if sig != 0 {
                task::linuxstate::note_thread_signal();
            }
            0
        }
        Err(error) => signal_err(error),
    }
}

/// `tgkill(tgid, tid, sig)`: like `tkill`, but the thread group must match.
pub(super) fn sys_tgkill(tgid: u64, tid: u64, sig: u64) -> u64 {
    if tgid as u32 as i32 <= 0 || tid as u32 as i32 <= 0 {
        return err(EINVAL);
    }
    if signal::tgid_of(tid as u32 as usize) != tgid as u32 as usize {
        return err(ESRCH);
    }
    sys_tkill(tid, sig)
}
