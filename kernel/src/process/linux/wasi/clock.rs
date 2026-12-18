//! `clock_res_get`, `clock_time_get` and `random_get`.

use super::user::{put, put_u64};
use super::Ret;
use wasiabi::{clock, errno};

/// Bytes filled between two interrupt windows.
const RANDOM_CHUNK: usize = 4096;
/// Bytes filled between two turns given to other tasks: a poll point
/// never switches, and WASI puts no bound on one call (a program may ask
/// for most of its memory), so the fill yields as `sched_yield` does.
const RANDOM_TURN: u64 = 64 * 1024;

/// Turns `random_get` has given up since boot (the suite's check).
#[cfg(lazyos_tests)]
static TURNS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Turns `random_get` has given up since boot.
#[cfg(lazyos_tests)]
pub(crate) fn random_turns() -> u64 {
    TURNS.load(core::sync::atomic::Ordering::Relaxed)
}

/// The two clocks served: the wall clock and the monotonic one. The CPU
/// time clocks are not kept per process here.
fn served(id: u64) -> Result<(), u16> {
    match id {
        id if id == u64::from(clock::REALTIME) || id == u64::from(clock::MONOTONIC) => Ok(()),
        id if id == u64::from(clock::PROCESS_CPUTIME) || id == u64::from(clock::THREAD_CPUTIME) => {
            Err(errno::NOTSUP)
        }
        _ => Err(errno::INVAL),
    }
}

/// `clock_res_get(id, out)`.
pub(super) fn res_get(id: u64, out: u64) -> Ret {
    served(id)?;
    put_u64(out, crate::arch::time::resolution_ns())
}

/// `clock_time_get(id, precision, out)`: nanoseconds, since the epoch for
/// the wall clock (0 before it) and since boot for the monotonic one.
pub(super) fn time_get(id: u64, out: u64) -> Ret {
    served(id)?;
    let ns = if id == u64::from(clock::MONOTONIC) {
        crate::arch::time::monotonic_ns()
    } else {
        let (sec, nsec) = crate::wallclock::now_ns();
        u64::try_from(sec)
            .unwrap_or(0)
            .saturating_mul(1_000_000_000)
            .saturating_add(u64::from(nsec))
    };
    put_u64(out, ns)
}

/// `random_get(buf, len)`: all `len` bytes, from the kernel's pool.
pub(super) fn random_get(buf: u64, len: u64) -> Ret {
    let mut chunk = [0u8; RANDOM_CHUNK];
    let mut done = 0u64;
    while done < len {
        let n = (len - done).min(RANDOM_CHUNK as u64) as usize;
        crate::entropy::fill(&mut chunk[..n]);
        put(buf.checked_add(done).ok_or(errno::FAULT)?, &chunk[..n])?;
        done += n as u64;
        if done % RANDOM_TURN == 0 && done < len {
            // The windows only latched the ticks since the last turn: their
            // expiry wakes whoever slept (the work a syscall's return does),
            // then they may run.
            crate::task::irqwork::at_syscall_exit();
            crate::task::switch::yield_now();
            #[cfg(lazyos_tests)]
            TURNS.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        } else {
            crate::latency::window::poll_point();
        }
    }
    Ok(())
}
