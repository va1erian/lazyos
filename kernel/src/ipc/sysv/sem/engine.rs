//! The values of a set, the operations on them, and those that wait.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::{Error, Semaphore};
use crate::sync::lock::Lock;
use crate::task::wait::WaitQueue;
use crate::task::WaitKind;
use crate::wallclock;

/// The highest value, and the furthest an undo may move one.
pub const VALUE_MAX: u16 = 32767;
/// Most (process, semaphore) pairs with something to undo in one set.
const UNDO_MAX: usize = 1024;

/// Operations of waiters tried in one go. Each waiter that is let through can
/// make others possible, in the worst case all of them in part, so who changed
/// one value would else be kept for very long.
const SETTLE_MAX: usize = 2048;
/// Those pairs in all sets: most processes that end have none.
static UNDO_ENTRIES: AtomicUsize = AtomicUsize::new(0);

/// How often operations were tried.
#[cfg(lazyos_tests)]
static ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

#[cfg(lazyos_tests)]
pub fn attempts() -> usize {
    ATTEMPTS.load(Ordering::Relaxed)
}

pub(super) fn nothing_to_undo() -> bool {
    UNDO_ENTRIES.load(Ordering::Acquire) == 0
}

#[cfg(lazyos_tests)]
pub fn undo_entries() -> usize {
    UNDO_ENTRIES.load(Ordering::Acquire)
}

/// One operation on a semaphore.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Op {
    pub index: u16,
    /// Add this, and wait while the value would be negative; or, for 0, wait
    /// for the value to be zero.
    pub change: i16,
    /// Do not wait for this one.
    pub nowait: bool,
    /// Take the change back when the process ends.
    pub undo: bool,
}

/// What keeps a call from being done.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Block {
    index: u16,
    /// It waits for zero, not for a rise.
    zero: bool,
    pub(super) nowait: bool,
    /// The value the semaphore must have before the call, or more when it waits
    /// for a rise. Until then there is no need to try.
    need: i32,
}

impl Block {
    fn gone(&self, values: &[Value]) -> bool {
        let value = i32::from(values[usize::from(self.index)].value);
        match self.zero {
            true => value == self.need,
            false => value >= self.need,
        }
    }
}

/// How far a call came.
pub(super) enum Tried {
    Done,
    Blocked(Block),
    Refused(Error),
}

/// A call that waits, as its task sees it.
pub(super) struct Waiter {
    pub(super) queue: WaitQueue,
    /// Set by whoever did its operations, or cannot do them any more.
    outcome: Lock<Option<Result<(), Error>>>,
}

impl Waiter {
    pub(super) fn outcome(&self) -> Option<Result<(), Error>> {
        *self.outcome.lock()
    }
}

/// A call that waits, as the set sees it.
struct Pending {
    waiter: Arc<Waiter>,
    pid: usize,
    ops: Vec<Op>,
    block: Block,
}

#[derive(Clone, Copy)]
struct Value {
    value: u16,
    pid: usize,
}

/// A set's values and its waiters.
pub(super) struct State {
    values: Vec<Value>,
    /// The first that came is first.
    pending: Vec<Pending>,
    /// What is added to a semaphore when a process ends. Never 0.
    undo: BTreeMap<(usize, u16), i16>,
    operated: i64,
    /// There may be more to do for those that wait ([`State::go_on`]).
    unsettled: bool,
    removed: bool,
}

impl State {
    pub(super) fn new(count: usize) -> Result<State, Error> {
        let mut values = Vec::new();
        values
            .try_reserve_exact(count)
            .map_err(|_| Error::NoMemory)?;
        values.resize(count, Value { value: 0, pid: 0 });
        Ok(State {
            values,
            pending: Vec::new(),
            undo: BTreeMap::new(),
            operated: 0,
            unsettled: false,
            removed: false,
        })
    }

    pub(super) fn operated(&self) -> i64 {
        self.operated
    }

    /// Do all of `ops` for process `pid`, or nothing.
    pub(super) fn attempt(&mut self, ops: &[Op], pid: usize) -> Tried {
        #[cfg(lazyos_tests)]
        ATTEMPTS.fetch_add(1, Ordering::Relaxed);
        if self.removed {
            return Tried::Refused(Error::Removed);
        }
        for (done, op) in ops.iter().enumerate() {
            let failed = match self.step(op, pid) {
                Ok(None) => continue,
                Ok(Some(mut block)) => {
                    // What the operations before it did to the semaphore.
                    let same = ops[..done].iter().filter(|other| other.index == op.index);
                    block.need -= same.map(|other| i32::from(other.change)).sum::<i32>();
                    Tried::Blocked(block)
                }
                Err(error) => Tried::Refused(error),
            };
            for op in ops[..done].iter().rev() {
                self.take_back(op, pid);
            }
            return failed;
        }
        for op in ops {
            self.values[usize::from(op.index)].pid = pid;
        }
        self.operated = wallclock::unix_secs();
        Tried::Done
    }

    /// Do one operation, or say what is in its way.
    fn step(&mut self, op: &Op, pid: usize) -> Result<Option<Block>, Error> {
        let value = self.values[usize::from(op.index)].value;
        let new = i32::from(value) + i32::from(op.change);
        if new < 0 || (op.change == 0 && value != 0) {
            return Ok(Some(Block {
                index: op.index,
                zero: op.change == 0,
                nowait: op.nowait,
                need: -i32::from(op.change),
            }));
        }
        let new = u16::try_from(new)
            .ok()
            .filter(|new| *new <= VALUE_MAX)
            .ok_or(Error::Range)?;
        if op.undo && op.change != 0 {
            let adjust = self.adjustment(pid, op.index) - i32::from(op.change);
            self.set_adjustment(pid, op.index, adjust)?;
        }
        self.values[usize::from(op.index)].value = new;
        Ok(None)
    }

    /// Reverse a [`State::step`] that was done.
    fn take_back(&mut self, op: &Op, pid: usize) {
        let value = &mut self.values[usize::from(op.index)].value;
        *value = value.wrapping_sub_signed(op.change);
        if op.undo && op.change != 0 {
            let adjust = self.adjustment(pid, op.index) + i32::from(op.change);
            // It was this before, so it is in range; and the steps are taken
            // back in reverse, so there is room for the pair it made.
            let _ = self.set_adjustment(pid, op.index, adjust);
        }
    }

    fn adjustment(&self, pid: usize, index: u16) -> i32 {
        i32::from(self.undo.get(&(pid, index)).copied().unwrap_or(0))
    }

    fn set_adjustment(&mut self, pid: usize, index: u16, adjust: i32) -> Result<(), Error> {
        if adjust.unsigned_abs() > u32::from(VALUE_MAX) {
            return Err(Error::Range);
        }
        let before = self.undo.len();
        if adjust == 0 {
            self.undo.remove(&(pid, index));
        } else {
            if before >= UNDO_MAX && !self.undo.contains_key(&(pid, index)) {
                return Err(Error::NoSpace);
            }
            self.undo.insert((pid, index), adjust as i16);
        }
        self.count_undo(before);
        Ok(())
    }

    /// Bring [`UNDO_ENTRIES`] in step: there were `before` pairs here.
    fn count_undo(&self, before: usize) {
        UNDO_ENTRIES.fetch_add(self.undo.len(), Ordering::AcqRel);
        UNDO_ENTRIES.fetch_sub(before, Ordering::AcqRel);
    }

    /// Leave `ops` with the set, to be done when `block` is out of the way.
    pub(super) fn park(&mut self, ops: Vec<Op>, pid: usize, block: Block) -> Arc<Waiter> {
        let waiter = Arc::new(Waiter {
            queue: WaitQueue::new(WaitKind::Pipe),
            outcome: Lock::new("System V semaphore waiter", None),
        });
        self.pending.push(Pending {
            waiter: Arc::clone(&waiter),
            pid,
            ops,
            block,
        });
        waiter
    }

    /// The task of `waiter` does not wait any longer.
    pub(super) fn withdraw(&mut self, waiter: &Arc<Waiter>) {
        self.pending
            .retain(|pending| !Arc::ptr_eq(&pending.waiter, waiter));
    }

    /// The values changed: do what can be done now of what waits, the first
    /// that came first. Returns the waiters to wake, and each of them has to
    /// [`State::go_on`]: after [`SETTLE_MAX`] operations it is their turn.
    pub(super) fn settle(&mut self) -> Vec<Arc<Waiter>> {
        self.unsettled = false;
        let mut able = Vec::new();
        let mut tried = 0;
        let mut at = 0;
        while at < self.pending.len() {
            crate::latency::window::poll_point();
            if !self.pending[at].block.gone(&self.values) {
                at += 1;
                continue;
            }
            let ops = core::mem::take(&mut self.pending[at].ops);
            let pid = self.pending[at].pid;
            tried += ops.len();
            let outcome = match self.attempt(&ops, pid) {
                Tried::Blocked(block) if !block.nowait => {
                    self.pending[at].ops = ops;
                    self.pending[at].block = block;
                    at += 1;
                    continue;
                }
                Tried::Blocked(_) => Err(Error::WouldBlock),
                Tried::Refused(error) => Err(error),
                Tried::Done => Ok(()),
            };
            let waiter = self.pending.remove(at).waiter;
            *waiter.outcome.lock() = Some(outcome);
            able.push(waiter);
            if outcome.is_ok() && ops.iter().any(|op| op.change != 0) {
                // An earlier one may be possible now.
                at = 0;
                if tried >= SETTLE_MAX {
                    self.unsettled = true;
                    break;
                }
            }
        }
        able
    }

    /// What a waiter does that was let through: the rest, if [`State::settle`]
    /// left any.
    pub(super) fn go_on(&mut self) -> Vec<Arc<Waiter>> {
        match self.unsettled {
            true => self.settle(),
            false => Vec::new(),
        }
    }

    /// The semaphores, and how many wait for each.
    pub(super) fn read(&self) -> Vec<Semaphore> {
        let mut all: Vec<Semaphore> = self
            .values
            .iter()
            .map(|value| Semaphore {
                value: value.value,
                pid: value.pid,
                waiting_rise: 0,
                waiting_zero: 0,
            })
            .collect();
        for pending in &self.pending {
            let semaphore = &mut all[usize::from(pending.block.index)];
            match pending.block.zero {
                true => semaphore.waiting_zero += 1,
                false => semaphore.waiting_rise += 1,
            }
        }
        all
    }

    /// Set the values from `first` on, for process `pid`. Nothing is undone to
    /// them any more.
    pub(super) fn write(&mut self, first: usize, values: &[u16], pid: usize) -> Vec<Arc<Waiter>> {
        for (semaphore, &value) in self.values[first..].iter_mut().zip(values) {
            *semaphore = Value { value, pid };
        }
        let before = self.undo.len();
        let set = first..first + values.len();
        self.undo
            .retain(|(_, index), _| !set.contains(&usize::from(*index)));
        self.count_undo(before);
        self.settle()
    }

    /// Undo what process `pid`, which has ended, asked for.
    pub(super) fn undo(&mut self, pid: usize) -> Vec<Arc<Waiter>> {
        let range = (pid, 0)..=(pid, u16::MAX);
        let adjustments: Vec<(u16, i16)> = self
            .undo
            .range(range)
            .map(|((_, index), adjust)| (*index, *adjust))
            .collect();
        if adjustments.is_empty() {
            return Vec::new();
        }
        let before = self.undo.len();
        for (index, adjust) in adjustments {
            self.undo.remove(&(pid, index));
            let semaphore = &mut self.values[usize::from(index)];
            // As far as it goes: nobody is left to wait.
            let value =
                (i32::from(semaphore.value) + i32::from(adjust)).clamp(0, i32::from(VALUE_MAX));
            *semaphore = Value {
                value: value as u16,
                pid,
            };
        }
        self.count_undo(before);
        self.operated = wallclock::unix_secs();
        self.settle()
    }

    /// The set is gone: nobody waits for it any more. Returns whom to wake.
    pub(super) fn abandon(&mut self) -> Vec<Arc<Waiter>> {
        self.removed = true;
        let waiters = core::mem::take(&mut self.pending).into_iter();
        waiters
            .map(|pending| {
                *pending.waiter.outcome.lock() = Some(Err(Error::Removed));
                pending.waiter
            })
            .collect()
    }
}

impl Drop for State {
    fn drop(&mut self) {
        UNDO_ENTRIES.fetch_sub(self.undo.len(), Ordering::AcqRel);
    }
}
