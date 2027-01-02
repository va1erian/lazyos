//! Sets of semaphores: `semget`, `semop`, `semctl`.
//!
//! One call changes any number of a set's semaphores, all or none. A call that
//! must wait leaves its operations with the set ([`engine`]), and whoever makes
//! them possible does them in its stead. So a waiter cannot miss a moment in
//! which a value was right, however soon the value changes again.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::table::{self, Table};
use super::{caller_pid, Error, Get, Header, Which, ALTER, READ};
use crate::fs::vfs::Id;
use crate::ipc::mqueue::Until;
use crate::sync::lock::Lock;
use crate::task::{self, WakeReason};

mod engine;
#[cfg(lazyos_tests)]
pub use engine::{attempts, undo_entries};
pub use engine::{Op, VALUE_MAX};
use engine::{State, Tried, Waiter};

/// Most semaphores in a set.
pub const SET_MAX: usize = 250;
/// Most operations in a call.
pub const OPS_MAX: usize = 100;

static SETS: Lock<Table<Set>> = Lock::new("System V semaphores", Table::new());

/// A set of semaphores.
struct Set {
    /// How many there are; it never changes.
    count: usize,
    state: Lock<State>,
}

/// What a set is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stat {
    pub header: Header,
    pub count: usize,
    /// The last successful operation, in Unix seconds; 0 before the first.
    pub operated: i64,
}

/// One semaphore.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Semaphore {
    pub value: u16,
    /// Which process changed it last.
    pub pid: usize,
    /// How many wait for the value to rise, and for it to be zero.
    pub waiting_rise: usize,
    pub waiting_zero: usize,
}

/// The id of the set with `get.key`, or of a new one of `count` semaphores,
/// which all start at zero. An existing one must have as many.
pub fn get(caller: Id, get: &Get, count: usize) -> Result<i32, Error> {
    if count > SET_MAX {
        return Err(Error::Invalid);
    }
    let suits = |set: &Set| match count <= set.count {
        true => Ok(()),
        false => Err(Error::Invalid),
    };
    table::get(&SETS, caller, get, suits, || {
        if count == 0 {
            return Err(Error::Invalid);
        }
        Ok(Set {
            count,
            state: Lock::new("System V semaphore set", State::new(count)?),
        })
    })
}

/// Do all of `ops`, in order, or none. When they cannot be done now: wait
/// `until` then, or refuse at once if the one in the way says so.
pub fn operate(caller: Id, id: i32, ops: Vec<Op>, until: Until) -> Result<(), Error> {
    if ops.is_empty() {
        return Err(Error::Invalid);
    }
    if ops.len() > OPS_MAX {
        return Err(Error::TooBig);
    }
    let want = match ops.iter().any(|op| op.change != 0) {
        true => ALTER,
        false => READ,
    };
    let set = table::open(&SETS, caller, id, 0)?;
    if ops.iter().any(|op| usize::from(op.index) >= set.count) {
        return Err(Error::NoSemaphore);
    }
    table::open(&SETS, caller, id, want)?;
    let pid = caller_pid();
    let waiter = {
        let mut state = set.state.lock();
        match state.attempt(&ops, pid) {
            Tried::Done => {
                let able = state.settle();
                drop(state);
                wake(able);
                return Ok(());
            }
            Tried::Refused(error) => return Err(error),
            Tried::Blocked(block) if block.nowait => return Err(Error::WouldBlock),
            Tried::Blocked(block) => state.park(ops, pid, block),
        }
    };
    set.wait(&waiter, until)
}

impl Set {
    /// Park until somebody has done the operations of `waiter`, or cannot.
    fn wait(&self, waiter: &Arc<Waiter>, until: Until) -> Result<(), Error> {
        let me = task::current();
        loop {
            // Interrupts are off, so nothing comes between the look at the
            // outcome and the park.
            if let Some(outcome) = waiter.outcome() {
                let able = self.state.lock().go_on();
                wake(able);
                return outcome;
            }
            let Some(deadline) = until.next_step() else {
                self.state.lock().withdraw(waiter);
                return Err(Error::TimedOut);
            };
            let interrupted = task::signal::wait_interrupted(me)
                || waiter.queue.wait_ns(me, deadline) == WakeReason::Interrupted;
            if interrupted && waiter.outcome().is_none() {
                self.state.lock().withdraw(waiter);
                return Err(Error::Interrupted);
            }
        }
    }

    fn stat(&self, header: Header) -> Stat {
        Stat {
            header,
            count: self.count,
            operated: self.state.lock().operated(),
        }
    }
}

/// Let those go on whose operations were done, or refused, for them.
fn wake(able: Vec<Arc<Waiter>>) {
    for waiter in able {
        waiter.queue.notify_all();
    }
}

/// What the set is.
pub fn stat(caller: Id, which: Which) -> Result<Stat, Error> {
    let (header, set) = table::inspect(&SETS, caller, which)?;
    Ok(set.stat(header))
}

/// Every set there is.
pub fn list(caller: Id) -> Result<Vec<Stat>, Error> {
    let sets = table::list(&SETS, caller)?;
    Ok(sets
        .into_iter()
        .map(|(header, set)| set.stat(header))
        .collect())
}

/// The semaphores of the set.
pub fn read(caller: Id, id: i32) -> Result<Vec<Semaphore>, Error> {
    let set = table::open(&SETS, caller, id, READ)?;
    let state = set.state.lock();
    Ok(state.read())
}

/// Give the semaphores from `first` on `values`. What processes would undo
/// of them when they end is forgotten.
pub fn write(caller: Id, id: i32, first: usize, values: &[u16]) -> Result<(), Error> {
    let set = table::open(&SETS, caller, id, ALTER)?;
    let fits = first
        .checked_add(values.len())
        .is_some_and(|end| end <= set.count);
    if !fits {
        return Err(Error::Invalid);
    }
    if values.iter().any(|value| *value > VALUE_MAX) {
        return Err(Error::Range);
    }
    let able = set.state.lock().write(first, values, caller_pid());
    if let Ok(entry) = SETS.lock().entry_mut(id) {
        entry.header.changed = crate::wallclock::unix_secs();
    }
    wake(able);
    Ok(())
}

/// How many semaphores the set has, which needs no permission.
pub fn count(caller: Id, id: i32) -> Result<usize, Error> {
    Ok(table::open(&SETS, caller, id, 0)?.count)
}

/// Give the set another owner, group and mode.
pub fn hand_over(caller: Id, id: i32, owner: (u32, u32), mode: u16) -> Result<(), Error> {
    table::hand_over(&SETS, caller, id, owner, mode).map(drop)
}

/// Take the set away. Whoever waits for it is told.
pub fn remove(caller: Id, id: i32) -> Result<(), Error> {
    let set = table::remove(&SETS, caller, id)?;
    let waiting = set.state.lock().abandon();
    wake(waiting);
    Ok(())
}

/// Process `pid` has ended: undo what it asked to have undone.
pub fn process_gone(pid: usize) {
    if engine::nothing_to_undo() {
        return;
    }
    let sets: Vec<Arc<Set>> = {
        let table = SETS.lock();
        table
            .iter()
            .map(|entry| Arc::clone(&entry.object))
            .collect()
    };
    for set in sets {
        let able = set.state.lock().undo(pid);
        wake(able);
        crate::latency::window::poll_point();
    }
}

/// What all sets take.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Usage {
    pub sets: usize,
    /// The highest place of one.
    pub highest: usize,
    pub semaphores: usize,
}

pub fn usage(caller: Id) -> Result<Usage, Error> {
    let (sets, highest) = table::usage(&SETS, caller)?;
    Ok(Usage {
        sets,
        highest,
        semaphores: SETS.lock().iter().map(|entry| entry.object.count).sum(),
    })
}
