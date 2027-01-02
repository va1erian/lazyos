//! How long a send or receive waits; System V IPC (`ipc::sysv`) waits so too.

use crate::arch::time::monotonic_ns;
use crate::wallclock::wall_to_monotonic_ns;

/// The wall clock can be set while a task waits for a time on it, and nothing
/// wakes the task then: it looks again this often.
const WALL_RECHECK_NS: u64 = 1_000_000_000;

/// The end of a wait.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Until {
    Forever,
    /// A time on the monotonic clock, in nanoseconds.
    At(u64),
    /// Seconds and nanoseconds on the wall clock, as Linux programs give it.
    Wall(u64, u64),
}

impl Until {
    /// How far to sleep now (`None`: until woken), or `None` if the time has
    /// come.
    pub(in crate::ipc) fn next_step(self) -> Option<Option<u64>> {
        let now = monotonic_ns();
        let (end, step) = match self {
            Until::Forever => return Some(None),
            Until::At(end) => (end, end),
            Until::Wall(seconds, nanos) => {
                let end = wall_to_monotonic_ns(seconds, nanos);
                (end, end.min(now.saturating_add(WALL_RECHECK_NS)))
            }
        };
        (end > now).then_some(Some(step))
    }
}
