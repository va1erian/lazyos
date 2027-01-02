//! POSIX-ish signals: state, delivery, and the kernel-side frame mechanics
//! (issue #60).
//!
//! The model is deliberately small but Linux-shaped:
//!
//! * state is split the way POSIX threads split it (issue #772, [`registry`]):
//!   dispositions and the shared pending set of process-directed signals are
//!   **per process**, keyed by the address space (`aspace`; tasks that share one
//!   are threads of one process); the blocked mask, the pending set of
//!   thread-directed signals (`tkill`/`tgkill`, faults) and the alternate
//!   stack are **per thread**, keyed by the task slot. A process-directed
//!   signal (`kill`) is taken by one thread that does not block it.
//! * each signal has a [`Disposition`]: default kernel action, ignore, or a
//!   user handler. [`default_action`] classifies the standard dispositions
//!   (term/stop/cont/ignore/core), and `SIGKILL`/`SIGSTOP` are never catchable.
//! * `send` queues a pending bit and wakes the blocked thread that may take it
//!   (the target of a thread-directed signal; one eligible thread for a
//!   process-directed one) with [`WakeReason::Interrupted`] so the blocking
//!   syscall returns `EINTR` at a point where the signal can be delivered. Fatal signals (`SIGKILL`, and
//!   defaults of term/core signals) end the whole thread group synchronously.
//! * `SIGCHLD` is queued even though its default is ignore: the pending bit is
//!   the observable record of the child event, and parents that installed a
//!   handler are woken for it.
//!
//! * a real-time signal waits as often as it was sent ([`pend`]), and a thread
//!   may take a signal instead of having it delivered ([`accept`]).
//!
//! Delivery happens at the two boundaries back to ring 3:
//!
//! * `deliver_linux` runs at the end of `process::linux::linux_dispatch`, on
//!   the way out of every Linux syscall. It rebuilds the signal frame from the
//!   context captured at `syscall` entry (plus the syscall result, which is the
//!   value `rt_sigreturn` must restore when the handler returns).
//! * [`sweep`] runs from the scheduler for tasks whose saved frame is a
//!   user frame, covering native `int 0x80` programs (whose syscall stub is not
//!   part of this issue's scope) and Linux tasks preempted in user mode. It
//!   applies default actions to all of them, but writes a handler frame only
//!   through the installed page table, i.e. for the interrupted task's own
//!   process; every other task gets its frame from [`deliver_on_resume`] once
//!   the scheduler has installed its table (issue #375).
//!
//! Linux frames follow the CPU's `struct rt_sigframe` exactly (restorer
//! pointer, `ucontext_t`, `siginfo_t`); `rt_sigreturn` parses the same
//! layout back. The bytes are the CPU's Linux ABI (`process::linux::abi`);
//! placing the frame, the user-address checks and the sanitising of what is
//! read back stay here ([`frames`], [`harden`]), the same for every CPU.

use alloc::vec::Vec;
use spin::Mutex;

use super::{
    current, process, wake_task_with, Kind, Task, TaskState, WaitKind, WakeReason, KERNEL_TASK,
    MAX_TASKS, NEEDS_REDRAW, TASKS,
};
use crate::arch::trap::UserContext;
use crate::mem::AddressSpace;
use crate::user_ptr;

mod accept;
mod access;
mod consts;
mod control;
mod deliver;
mod execkill;
mod fault;
mod frames;
mod groupend;
pub mod harden;
pub mod killwatch;
mod native;
mod pend;
mod registry;
mod send;
mod stop;
mod sweep;
mod types;

#[cfg_attr(not(lazyos_tests), allow(unused_imports))] // the execmem suite checks the rule
pub use fault::segv_code;
pub use fault::{deliver_exception, deliver_fault};
#[cfg_attr(not(lazyos_tests), allow(unused_imports))] // the filemap suite checks the limit
pub use sweep::FRAME_DEFER_LIMIT;
pub use sweep::{deliver_on_resume, finish_sweep, sweep, wait_interrupted};

pub use harden::{die_with_segv, restore_frame};
pub use native::{deliver_native, fatal_pending, must_unwind, native_fatal_pending};
pub use send::{kill, kill_all_but, kill_terminal_group, send_tid};

pub use accept::*;
pub use access::*;
pub use consts::*;
pub use control::*;
pub use deliver::*;
pub use execkill::*;
pub use frames::*;
pub use groupend::*;
pub use pend::exec_pending;
use pend::{drop_all, drop_dead, put, take_one, Further};
#[cfg(lazyos_tests)]
pub use pend::{queued, QUEUED_MAX};
use registry::*;
pub use registry::{
    ensure_process, exec_thread, forget, fork_inherit, registry_locked, thread_born,
    thread_generation,
};
pub use stop::ends_sleep;
use stop::{continue_process, stop_process};
pub use types::*;

#[cfg(lazyos_tests)]
pub use registry::harness;

/// The bit of signal `sig` in a 64-bit set, numbered as Linux's `sigset_t`
/// numbers it (`1 << (sig - 1)`): every signal 1..=64 has one, and a set
/// crosses the Linux ABI unchanged. Signal 0 means "no signal" and has no bit;
/// callers reject it (or return, for a probe) before they come here.
pub const fn bit(sig: u8) -> u64 {
    1u64 << (sig - 1)
}

/// All signals that can never be blocked or caught.
pub const UNCATCHABLE: u64 = bit(SIGKILL) | bit(SIGSTOP);

/// A fixed-capacity slot list. Signal paths run in IRQ and scheduler context,
/// where the heap lock may be held by the preempted task, so they must not
/// allocate; `MAX_TASKS` is small enough to collect into a stack array.
struct SlotList {
    /// One bit per slot: 128 bytes at 1024 slots, so a list lives on the
    /// kernel stack of a signal path without costing it 8 KiB (issue #774).
    words: [u64; super::slotmask::WORDS],
}

impl SlotList {
    fn new() -> Self {
        SlotList {
            words: [0; super::slotmask::WORDS],
        }
    }

    fn push(&mut self, slot: usize) {
        self.words[slot / 64] |= 1 << (slot % 64);
    }

    fn is_empty(&self) -> bool {
        self.words.iter().all(|word| *word == 0)
    }

    /// The slots in ascending order. Visits set bits only: the scheduler's
    /// signal sweep walks one of these on every entry, nearly always empty,
    /// and testing all [`MAX_TASKS`] bits cost each entry about 600 cycles.
    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        super::slotmask::set_bits(&self.words)
    }
}

/// The slots a [`SlotList`] holding `slots` walks (the suite's check of
/// the bit walk the sweep uses).
#[cfg(lazyos_tests)]
pub fn slot_list_walk(slots: &[usize]) -> Vec<usize> {
    let mut list = SlotList::new();
    for &slot in slots {
        list.push(slot);
    }
    list.iter().collect()
}

/// The pending set with the uncatchable bits removed (defensive).
const fn clean_mask(mask: u64) -> u64 {
    mask & !UNCATCHABLE
}

/// Lowest numbered signal set in `mask`: the inverse of [`bit`].
fn lowest_signal(mask: u64) -> Option<u8> {
    (mask != 0).then(|| mask.trailing_zeros() as u8 + 1)
}

/// The `(aspace, kind)` of a live slot.
fn slot_info(slot: usize) -> Option<(AddressSpace, Kind)> {
    let tasks = TASKS.lock();
    tasks
        .get(slot)
        .and_then(|task| task.as_ref())
        .map(|task| (task.aspace, task.kind))
}

/// The slots of the live threads of process `aspace`.
fn threads_of(aspace: AddressSpace) -> SlotList {
    let mut threads = SlotList::new();
    let tasks = TASKS.lock();
    for (slot, task) in tasks.iter().enumerate() {
        let live = |task: &Task| task.aspace == aspace && task.state != TaskState::Done;
        if task.as_ref().is_some_and(live) {
            threads.push(slot);
        }
    }
    threads
}

/// The `(slot, aspace)` of the current task.
fn current_info() -> Option<(usize, AddressSpace)> {
    let slot = current();
    slot_info(slot).map(|(aspace, _)| (slot, aspace))
}

/// The thread group id of a slot, as `getpid` reports it: the leader's pid.
pub fn tgid_of(slot: usize) -> usize {
    crate::task::family::leader_of(&TASKS.lock(), slot)
}
