//! `FS:WAIT`: how long a filesystem caller waited for a contended lock.
//!
//! The mount tables and each ext2 volume's gate are `YieldMutex`es held
//! while their holder waits for a disk or a user-space daemon. A caller that
//! finds one taken waits for that whole hold. Every such wait of 1 ms or more
//! prints one budgeted line naming the lock, the time and the holder:
//!
//! ```text
//! FS:WAIT lock=vfs us=595123 task=init holder=keyd
//! ```
//!
//! and the per-lock totals ([`totals`]) say what a boot paid in all, so a
//! change to who holds what (the mount table released across filesystem
//! calls, `vfs/table.rs`) is measured on the same counters on both sides.
//! An uncontended lock costs one `try_lock` and nothing else.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::task::relax::{YieldGuard, YieldMutex};

/// Which kind of lock a caller waited for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lock {
    /// The native mount table.
    Table,
    /// The Linux ABI mount table.
    AbiTable,
    /// An ext2 volume's gate.
    Gate,
}

impl Lock {
    fn name(self) -> &'static str {
        match self {
            Lock::Table => "vfs",
            Lock::AbiTable => "abi-vfs",
            Lock::Gate => "ext2",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Waits shorter than this are counted but not printed.
const LINE_NS: u64 = 1_000_000;

/// Per lock kind: contended acquisitions, total and longest wait (ns).
static COUNT: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static TOTAL_NS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static MAX_NS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// Lines allowed per ten seconds, all locks together.
static BUDGET: tracefmt::Budget = tracefmt::Budget::new(64, 1000);

/// A task's name as `comm` keeps it.
type Comm = ([u8; 16], usize);

/// Take `mutex`, recording how long the caller waited if it was taken.
pub fn lock<T>(which: Lock, mutex: &YieldMutex<T>) -> YieldGuard<'_, T> {
    if let Some(guard) = mutex.try_lock() {
        return guard;
    }
    // The names are read before the wait (only then is the holder known),
    // and only when the line can be printed at all. A caller may hold a
    // mount table here (a filesystem not opted in is called under it and
    // takes its ext2 gate): the task table comes after both in the lock
    // order, so reading it is in order.
    let names = crate::trace::enabled(tracefmt::Channel::Fs).then(|| {
        let holder = mutex
            .holder()
            .map_or(([0; 16], 0), crate::task::linuxstate::comm);
        (
            crate::task::linuxstate::comm(crate::task::current()),
            holder,
        )
    });
    let start = crate::arch::clock::monotonic_ns();
    let guard = mutex.lock();
    let waited = crate::arch::clock::monotonic_ns().saturating_sub(start);
    note(which, waited, names);
    guard
}

/// Count one wait of `ns` and print it when it is long.
fn note(which: Lock, ns: u64, names: Option<(Comm, Comm)>) {
    let index = which.index();
    COUNT[index].fetch_add(1, Ordering::Relaxed);
    TOTAL_NS[index].fetch_add(ns, Ordering::Relaxed);
    MAX_NS[index].fetch_max(ns, Ordering::Relaxed);
    let Some(((own, own_len), (comm, len))) = names.filter(|_| ns >= LINE_NS) else {
        return;
    };
    match BUDGET.charge(crate::task::ticks()) {
        tracefmt::Charge::Deny => return,
        tracefmt::Charge::AllowAfter(n) => {
            crate::trace::line!(tracefmt::Channel::Fs, "WAIT:SUPPRESSED n={n}");
        }
        tracefmt::Charge::Allow => {}
    }
    let name = core::str::from_utf8(&comm[..len]).unwrap_or("?");
    let waiter = core::str::from_utf8(&own[..own_len]).unwrap_or("?");
    crate::trace::event!(
        tracefmt::Channel::Fs,
        "WAIT",
        lock = which.name(),
        us = ns / 1000,
        task = waiter,
        holder = if name.is_empty() { "-" } else { name },
    );
}

/// `(count, total ns, longest ns)` of the contended waits for `which`.
pub fn totals(which: Lock) -> (u64, u64, u64) {
    let index = which.index();
    (
        COUNT[index].load(Ordering::Relaxed),
        TOTAL_NS[index].load(Ordering::Relaxed),
        MAX_NS[index].load(Ordering::Relaxed),
    )
}

/// Totals already reported, so an idle system prints nothing.
static REPORTED: AtomicU64 = AtomicU64::new(0);

/// `FS:WAITS`: every lock kind's totals in one line, when they moved since
/// the last one (the flusher calls this every 30 s; the measurement harness
/// reads the last line of a boot).
pub fn report() {
    let (table, abi, gate) = (
        totals(Lock::Table),
        totals(Lock::AbiTable),
        totals(Lock::Gate),
    );
    let seen = table.0 + abi.0 + gate.0;
    if REPORTED.swap(seen, Ordering::Relaxed) == seen {
        return;
    }
    crate::trace::event!(
        tracefmt::Channel::Fs,
        "WAITS",
        vfs_n = table.0,
        vfs_us = table.1 / 1000,
        vfs_max_us = table.2 / 1000,
        abi_n = abi.0,
        abi_us = abi.1 / 1000,
        abi_max_us = abi.2 / 1000,
        ext2_n = gate.0,
        ext2_us = gate.1 / 1000,
        ext2_max_us = gate.2 / 1000,
    );
}
