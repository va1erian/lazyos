//! Which clock a Linux clock id names.
//!
//! 0 to 11 are the system's clocks. Nothing here slews a clock, suspends the
//! machine or knows leap seconds, so they come down to three kinds: the wall
//! clock, the time since boot, and the processor time of the caller
//! (`CLOCK_PROCESS_CPUTIME_ID`, `CLOCK_THREAD_CPUTIME_ID`). A negative id, which
//! `clock_getcpuclockid` makes, names the processor time of some process, or of
//! a thread of the caller's own; the rest of its bits are `include/linux/posix-timers.h`'s.
//! What a caller may know of another process is decided where `/proc` and
//! `os.lazy.process.v1` ask too ([`process::cpu_time`]).

use crate::ipc::kernel_services::process;
use crate::task::cputime::{Spent, Whose};
use crate::task::{self, family, linuxstate};

/// What a clock shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Clock {
    /// Time since 1970.
    Wall,
    /// Time since boot.
    Monotonic,
    /// The time `whose` has run; in the program only, with `user`.
    Cpu { whose: Whose, user: bool },
}

const PROCESS_CPUTIME: i32 = 2;
const THREAD_CPUTIME: i32 = 3;

impl Clock {
    /// The clock `id` (a `clockid_t`) names, if there can be such a one.
    pub(super) fn named(id: u64) -> Option<Clock> {
        // CLOCK_REALTIME, _REALTIME_COARSE, _REALTIME_ALARM, _TAI.
        const WALL: [i32; 4] = [0, 5, 8, 11];
        // CLOCK_MONOTONIC, _MONOTONIC_RAW, _MONOTONIC_COARSE, _BOOTTIME and
        // _BOOTTIME_ALARM.
        const MONOTONIC: [i32; 5] = [1, 4, 6, 7, 9];
        let all = |whose| Clock::Cpu { whose, user: false };
        match id as i32 {
            id if WALL.contains(&id) => Some(Clock::Wall),
            id if MONOTONIC.contains(&id) => Some(Clock::Monotonic),
            PROCESS_CPUTIME => Some(all(Whose::Process(linuxstate::tgid()))),
            THREAD_CPUTIME => Some(all(Whose::Thread(task::current()))),
            id if id < 0 => encoded(id),
            _ => None,
        }
    }

    /// The same for the calls that wait for a time: `Err` when the clock exists but
    /// cannot be waited for.
    pub(super) fn timed(id: u64) -> Result<Option<Clock>, ()> {
        // CLOCK_REALTIME, _MONOTONIC, _BOOTTIME and _TAI; the others are only read.
        match id as i32 {
            0 | 1 | 7 | 11 | PROCESS_CPUTIME | THREAD_CPUTIME | i32::MIN..=-1 => {
                Ok(Self::named(id))
            }
            _ if Self::named(id).is_some() => Err(()),
            _ => Ok(None),
        }
    }

    /// What it shows, as seconds and nanoseconds; `None` when it is the time of a
    /// process or a thread that there is not.
    pub(super) fn read(self) -> Option<(i64, u32)> {
        let split = |ns: u64| ((ns / 1_000_000_000) as i64, (ns % 1_000_000_000) as u32);
        match self {
            Clock::Wall => Some(crate::wallclock::now_ns()),
            Clock::Monotonic => Some(split(crate::arch::time::monotonic_ns())),
            Clock::Cpu { whose, user } => {
                let spent = process::cpu_time(whose)?;
                Some(split(if user { spent.user } else { spent.total() }))
            }
        }
    }
}

/// The clock of the negative `id`: the complement of a pid or a tid (0: the
/// caller's own) above three bits, one for a thread and two for what is counted.
fn encoded(id: i32) -> Option<Clock> {
    const THREAD: i32 = 4;
    let user = match id & 3 {
        0 | 2 => false,
        1 => true,
        // A device's clock (`/dev/ptp0`).
        _ => return None,
    };
    let number = usize::try_from(!(id >> 3)).ok()?;
    let own = linuxstate::tgid();
    let whose = match (id & THREAD != 0, number) {
        (false, 0) => Whose::Process(own),
        (false, pid) => Whose::Process(pid),
        (true, 0) => Whose::Thread(task::current()),
        (true, tid) if tid < task::MAX_TASKS && family::process_of(tid) == own => {
            // After an `execve` from another thread that one answers to the pid.
            Whose::Thread(family::running_as(tid))
        }
        _ => return None,
    };
    Some(Clock::Cpu { whose, user })
}

/// [`Spent`] in clock ticks of 1/100 s, as `times` and `/proc` count.
pub(super) fn ticks(spent: Spent) -> [u64; 2] {
    const NS_PER_TICK: u64 = 10_000_000;
    [spent.user / NS_PER_TICK, spent.system / NS_PER_TICK]
}
