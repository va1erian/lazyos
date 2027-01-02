//! Where signal state lives, and the one rule about who owns what (issue #772).
//!
//! POSIX splits a process's signal state, and so does this module:
//!
//! * [`Signals`] is **per process**, keyed by the address space (`aspace`; tasks
//!   that share one are threads of a process): the dispositions
//!   (`rt_sigaction`), the *shared* pending set that process-directed signals
//!   (`kill`, `SIGCHLD`, the terminal's `^C`) wait in until some thread that
//!   does not block them takes one, and the group-exit status.
//! * [`ThreadSig`] is **per thread**, keyed by the task slot: the blocked mask
//!   (`rt_sigprocmask`, `ppoll`'s temporary mask, `sigsuspend`), the thread's
//!   own pending set that thread-directed signals (`tkill`/`tgkill`, `SIGPIPE`,
//!   synchronous faults) wait in and are delivered from on that thread alone,
//!   and the alternate stack (`sigaltstack`).
//!
//! The thread table is a fixed array in `.bss` (the scheduler reads it, and
//! signal paths must not allocate there). Both tables sit behind separate
//! locks, always taken process table first, thread table second, and both after
//! the task table. A slot's [`ThreadSig`] is reset when its task is created
//! ([`thread_born`], [`fork_inherit`]), so a recycled slot never inherits a
//! dead thread's mask or pending signals.

use super::*;
use crate::mem::AddressSpace;

/// Process signal state, keyed by address space. A process's PML4 is created at
/// `spawn`/`fork`, freed at reap/exec, and never changes while live, so the key
/// is stable exactly as long as the process is.
pub(super) struct Signals {
    pub(super) aspace: AddressSpace,
    /// Process-directed signals waiting for a thread that does not block them.
    pub(super) pending: u64,
    /// A stop signal was sent to the process or a thread of it since the last
    /// `SIGCONT`, so one may wait somewhere: `timer_gate` asks without a walk.
    pub(super) stop_sent: bool,
    pub(super) actions: [Disposition; NSIG],
    /// The `siginfo` of each signal in [`Signals::pending`].
    pub(super) infos: [SigInfo; NSIG],
    /// Real-time signals that wait behind the first of their number, for the
    /// process and for its threads, oldest first ([`pend`](super::pend)).
    pub(super) further: Vec<Further>,
    /// The exit status of a group exit in progress (a `SIGKILL`, or a fatal
    /// default that one thread already acted on): Linux's
    /// `signal->group_exit_code`. Threads parked inside the kernel when it
    /// began finish with this status once they leave the kernel, whatever
    /// signal they meet on the way out.
    pub(super) group_exit: Option<u64>,
    /// Whether [`Signals::group_exit`] is `128 + signal` (a death by signal,
    /// which `wait4` reports as the signal) or an ordinary exit status that
    /// merely looks like one (`exit_group(130)`): the status alone cannot say.
    pub(super) group_signaled: bool,
    /// When the kill began (`arch::time::monotonic_ns`; 0: none), so
    /// [`killwatch`](super::killwatch) can name a process that has not
    /// finished a second later, and whether it already did.
    pub(super) kill_at_ns: u64,
    pub(super) slow_reported: bool,
    /// The thread whose `execve` is ending the others (0: none; see
    /// [`execkill`](super::execkill)). Never cleared: the entry is dropped
    /// with the old address space once the exec has moved on.
    pub(super) exec_by: usize,
}

impl Signals {
    fn new(aspace: AddressSpace) -> Self {
        Signals {
            aspace,
            pending: 0,
            actions: [Disposition::Default; NSIG],
            infos: [SigInfo::user(0, SI_USER); NSIG],
            further: Vec::new(),
            group_exit: None,
            group_signaled: false,
            kill_at_ns: 0,
            slow_reported: false,
            stop_sent: false,
            exec_by: 0,
        }
    }
}

impl ThreadSig {
    /// Whether the thread keeps `sig` from being delivered: it blocks it, or
    /// waits to take it.
    pub(super) fn holds(&self, sig: u8) -> bool {
        (self.blocked | self.waiting) & bit(sig) != 0
    }

    /// Whether the thread waits to take `sig`. One that another thread's `execve`
    /// ends does no more: the signal stays for the process, which goes on.
    pub(super) fn awaits(&self, sig: u8) -> bool {
        self.waiting & bit(sig) != 0 && self.pending & bit(SIGKILL) == 0
    }

    /// Whether the thread is to be told of `sig`.
    pub(super) fn takes(&self, sig: u8) -> bool {
        self.blocked & bit(sig) == 0 || self.awaits(sig)
    }

    /// Give the thread `sig` if it waits for it; whether it did. It then waits no
    /// more, so the next signal goes to another thread.
    pub(super) fn hand(&mut self, sig: u8, info: SigInfo) -> bool {
        let waits = self.awaits(sig);
        if waits {
            self.waiting = 0;
            self.handed = Some((sig, info));
        }
        waits
    }
}

/// One thread's signal state. Every field is zero when the slot is unused.
pub(super) struct ThreadSig {
    pub(super) blocked: u64,
    /// What the thread is waiting to take ([`accept`](super::accept)): these
    /// wake it although it blocks them.
    pub(super) waiting: u64,
    /// The signal that ended that wait: the thread's alone from the moment it
    /// was sent, so no other thread takes it or lets it go meanwhile.
    pub(super) handed: Option<(u8, SigInfo)>,
    /// Thread-directed signals: delivered on this thread only, whatever the
    /// other threads of the process block.
    pub(super) pending: u64,
    /// The `siginfo` of each signal in [`ThreadSig::pending`].
    pub(super) infos: [SigInfo; NSIG],
    pub(super) altstack: AltStack,
    /// True while a handler delivered with `SA_ONSTACK` runs, so a nested
    /// signal reuses the current stack instead of re-entering the alt stack.
    pub(super) on_altstack: bool,
    /// The mask `rt_sigsuspend` (or `ppoll`'s temporary mask) replaced:
    /// restored when the handler it woke for returns (it becomes that frame's
    /// saved mask), or at once when no handler ran.
    pub(super) suspend_restore: Option<u64>,
    /// Which task has lived in this slot: a fresh value for every task, so
    /// something that remembers a thread by slot (a `SIGEV_THREAD_ID` timer)
    /// can tell it from a successor.
    pub(super) generation: u64,
    /// The tick at which the timer sweep first left a handler undelivered
    /// because its frame needs a file page read in, which an interrupt cannot
    /// do (`sweep::frame_waits_for_file`); 0 when nothing is deferred.
    pub(super) frame_deferred_at: u64,
}

impl ThreadSig {
    const NEW: ThreadSig = ThreadSig {
        blocked: 0,
        waiting: 0,
        handed: None,
        pending: 0,
        infos: [SigInfo::user(0, SI_USER); NSIG],
        altstack: AltStack::DISABLED,
        on_altstack: false,
        suspend_restore: None,
        generation: 0,
        frame_deferred_at: 0,
    };
}

/// The last generation handed to a task.
static GENERATION: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

fn next_generation() -> u64 {
    GENERATION.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1
}

/// The generation of the task now in `slot` (0 for a slot never used).
pub fn thread_generation(slot: usize) -> u64 {
    THREADS
        .lock()
        .get(slot)
        .map_or(0, |thread| thread.generation)
}

/// The process table. Lock order: task table, then this, then [`THREADS`].
static PROCS: Mutex<Vec<Signals>> = Mutex::new(Vec::new());

/// The thread table, indexed by task slot.
static THREADS: Mutex<[ThreadSig; MAX_TASKS]> = Mutex::new([ThreadSig::NEW; MAX_TASKS]);

/// Run `f` with the signal state of process `aspace`, creating it on first use.
pub(super) fn with_signals<R>(aspace: AddressSpace, f: impl FnOnce(&mut Signals) -> R) -> R {
    let mut all = PROCS.lock();
    let index = proc_index(&mut all, aspace);
    f(&mut all[index])
}

/// Run `f` with the signal state of thread `slot`.
pub(super) fn with_thread<R>(slot: usize, f: impl FnOnce(&mut ThreadSig) -> R) -> R {
    f(&mut THREADS.lock()[slot])
}

/// Run `f` with the state of process `aspace` and of its thread `slot` together,
/// the view delivery needs: one atomic look at the shared and the private set.
pub(super) fn with_both<R>(
    aspace: AddressSpace,
    slot: usize,
    f: impl FnOnce(&mut Signals, &mut ThreadSig) -> R,
) -> R {
    let mut all = PROCS.lock();
    let index = proc_index(&mut all, aspace);
    let mut threads = THREADS.lock();
    f(&mut all[index], &mut threads[slot])
}

/// Run `f` with the state of process `aspace` and every thread's.
pub(super) fn with_process<R>(
    aspace: AddressSpace,
    f: impl FnOnce(&mut Signals, &[ThreadSig; MAX_TASKS]) -> R,
) -> R {
    let mut all = PROCS.lock();
    let index = proc_index(&mut all, aspace);
    f(&mut all[index], &THREADS.lock())
}

/// Run `f` with the states of the address spaces `old` and `new` (two different
/// ones, or `f` is not run) and thread `slot`'s: an `execve`.
pub(super) fn with_exec(
    slot: usize,
    old: AddressSpace,
    new: AddressSpace,
    f: impl FnOnce(&mut Signals, &mut Signals, &mut ThreadSig),
) {
    let mut all = PROCS.lock();
    let pair = [proc_index(&mut all, old), proc_index(&mut all, new)];
    if let Ok([from, to]) = all.get_disjoint_mut(pair) {
        f(from, to, &mut THREADS.lock()[slot]);
    }
}

/// Run `f` over both tables without creating anything: the process list and
/// the thread array. For the scheduler's scans.
pub(super) fn peek<R>(f: impl FnOnce(&[Signals], &[ThreadSig; MAX_TASKS]) -> R) -> R {
    let procs = PROCS.lock();
    let threads = THREADS.lock();
    f(&procs, &threads)
}

fn proc_index(all: &mut Vec<Signals>, aspace: AddressSpace) -> usize {
    match all.iter().position(|state| state.aspace == aspace) {
        Some(index) => index,
        None => {
            all.push(Signals::new(aspace));
            all.len() - 1
        }
    }
}

/// Make sure process `aspace` has its signal state. A timer fires from the
/// scheduler's interrupt, where nothing may allocate, and the registry grows
/// its process list on first use: the syscall that arms a timer calls this
/// first so the interrupt only ever finds an entry.
pub fn ensure_process(aspace: AddressSpace) {
    with_signals(aspace, |_| {});
}

/// Whether a signal table lock is held right now (the NMI hang report, issue #382).
pub fn registry_locked() -> bool {
    PROCS.is_locked() || THREADS.is_locked()
}

/// Drop a torn-down address space's signal state.
pub fn forget(aspace: AddressSpace) {
    PROCS.lock().retain(|state| state.aspace != aspace);
}

/// A task came to life in `slot`. A thread (or a program started by one)
/// begins with `creator`'s blocked mask, as Linux's `clone` copies it; any
/// other new task starts with nothing blocked. Nothing is pending and no
/// alternate stack is set up: a thread does not inherit its creator's.
pub fn thread_born(slot: usize, creator: Option<usize>) {
    let mut threads = THREADS.lock();
    let blocked = creator.map_or(0, |creator| threads[creator].blocked);
    threads[slot] = ThreadSig {
        blocked,
        generation: next_generation(),
        ..ThreadSig::NEW
    };
}

/// Inherit signal state across `fork`: the process gets the dispositions, and
/// its one thread the calling thread's blocked mask and alternate stack (POSIX
/// `fork` copies the calling thread's). A fresh process starts with nothing
/// pending. Ignored signals stay ignored, exactly like Linux; installed
/// handlers are inherited too.
pub fn fork_inherit(
    parent_slot: usize,
    parent: AddressSpace,
    child_slot: usize,
    child: AddressSpace,
) {
    let mut all = PROCS.lock();
    let mut inherited = Signals::new(child);
    if let Some(state) = all.iter().find(|state| state.aspace == parent) {
        inherited.actions = state.actions;
    }
    all.retain(|state| state.aspace != child);
    all.push(inherited);
    let mut threads = THREADS.lock();
    let (blocked, altstack) = {
        let calling = &threads[parent_slot];
        (calling.blocked, calling.altstack)
    };
    threads[child_slot] = ThreadSig {
        blocked,
        altstack,
        generation: next_generation(),
        ..ThreadSig::NEW
    };
}

/// `execve` replaced the address space of the thread in `slot`: the blocked
/// mask and the thread's pending signals survive (Linux keeps both), the
/// alternate stack and any suspend in progress do not.
pub fn exec_thread(slot: usize) {
    let mut threads = THREADS.lock();
    let thread = &mut threads[slot];
    thread.altstack = AltStack::DISABLED;
    thread.on_altstack = false;
    thread.suspend_restore = None;
}

/// Test-harness hooks (issue #62): reset the registry between tests.
#[cfg(lazyos_tests)]
pub mod harness {
    use super::*;

    /// Clear all process and thread signal state.
    pub fn reset() {
        PROCS.lock().clear();
        let mut threads = THREADS.lock();
        for thread in threads.iter_mut() {
            *thread = ThreadSig::NEW;
        }
    }

    /// Set or clear the "handler frame deferred" mark the timer sweep leaves
    /// (`frame_deferred`): a wait must not park while it is set.
    pub fn set_frame_deferred(slot: usize, on: bool) {
        with_thread(slot, |thread| thread.frame_deferred_at = u64::from(on));
    }

    /// Let `slot` wait for the signals of `set`, as `accept::wait_for` does; the
    /// signal it was given before.
    pub fn set_waiting(slot: usize, set: u64) -> Option<(u8, u64)> {
        with_thread(slot, |thread| {
            thread.waiting = set;
            thread.handed.take().map(|(sig, info)| (sig, info.addr))
        })
    }

    /// Mark `slot` as the thread another one's `execve` ends.
    pub fn kill_thread(slot: usize) {
        with_thread(slot, |thread| thread.pending |= bit(SIGKILL));
    }

    /// Number of process entries (leak check for tests).
    pub fn registry_len() -> usize {
        PROCS.lock().len()
    }

    /// Number of slots holding any thread signal state (leak check for tests).
    pub fn threads_in_use() -> usize {
        THREADS
            .lock()
            .iter()
            .filter(|thread| {
                thread.blocked != 0
                    || thread.pending != 0
                    || thread.altstack.enabled
                    || thread.suspend_restore.is_some()
            })
            .count()
    }
    /// The `siginfo` the kernel last recorded for `sig` on the current
    /// thread: what a `SA_SIGINFO` handler is shown (a kernel-thread test
    /// task has no user frame to read it from). A synchronous fault is
    /// queued on the faulting thread, so its record is the thread's.
    pub fn recorded_info(sig: u8) -> Option<SigInfo> {
        let (slot, _) = super::super::current_info()?;
        Some(with_thread(slot, |thread| thread.infos[sig as usize]))
    }

    /// Drop every pending signal of `slot` and of its process (the mask is
    /// kept): a test that counts a timer's signals one at a time.
    pub fn clear_pending(slot: usize) {
        if let Some((aspace, _)) = super::super::slot_info(slot) {
            with_signals(aspace, |state| {
                state.pending = 0;
                state.further.clear();
            });
        }
        with_thread(slot, |thread| thread.pending = 0);
    }

    /// The `siginfo` recorded for a process-directed `sig` (`kill`, an
    /// interval timer) of `slot`'s process.
    pub fn recorded_process_info(slot: usize, sig: u8) -> Option<SigInfo> {
        let (aspace, _) = super::super::slot_info(slot)?;
        Some(with_signals(aspace, |state| state.infos[sig as usize]))
    }
}
