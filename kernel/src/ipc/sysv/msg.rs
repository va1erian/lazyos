//! Message queues: `msgget`, `msgsnd`, `msgrcv`, `msgctl`.
//!
//! Each message has a type, and a receiver says which types it wants. A waiting
//! caller asks for the queue anew each time it looks, so one whose right was
//! taken away meanwhile gets nothing any more.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::table::{self, Table};
use super::{caller_pid, Error, Get, Header, Which, ALTER, READ};
use crate::fs::vfs::Id;
use crate::ipc::mqueue::Until;
use crate::sync::lock::Lock;
use crate::task::wait::WaitQueue;
use crate::task::{self, WaitKind, WakeReason};
use crate::wallclock;

/// Longest message.
pub const SIZE_MAX: usize = 8192;
/// Bytes a queue holds, and the most it may be told to.
pub const BYTES_MAX: usize = 16384;
/// Messages a queue holds: each takes room beside its bytes, and may have none.
pub const MESSAGES_MAX: usize = 1024;

static QUEUES: Lock<Table<Queue>> = Lock::new("System V message queues", Table::new());

/// A message queue.
struct Queue {
    state: Lock<State>,
    readers: WaitQueue,
    writers: WaitQueue,
}

struct State {
    /// The oldest first.
    messages: VecDeque<Message>,
    /// The bytes in them, and how many may be.
    bytes: usize,
    capacity: usize,
    sent: Last,
    received: Last,
    removed: bool,
}

/// Who did something last, and when; zeros before the first.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Last {
    pub pid: usize,
    pub at: i64,
}

impl Last {
    fn now(pid: usize) -> Last {
        Last {
            pid,
            at: wallclock::unix_secs(),
        }
    }
}

/// A message: what kind it is of (at least 1), and its bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Message {
    pub kind: i64,
    pub data: Vec<u8>,
}

/// Which message a receiver takes, always the oldest that will do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pick {
    Any,
    Kind(i64),
    Not(i64),
    /// One of the lowest kind there is, if that is not above this.
    LowestTo(i64),
}

impl Pick {
    /// Where the message is among `messages`.
    fn find(self, messages: &VecDeque<Message>) -> Option<usize> {
        let mut all = messages.iter().enumerate();
        match self {
            Pick::Any => all.next(),
            Pick::Kind(kind) => all.find(|(_, message)| message.kind == kind),
            Pick::Not(kind) => all.find(|(_, message)| message.kind != kind),
            Pick::LowestTo(most) => all
                .filter(|(_, message)| message.kind <= most)
                // The first of several lowest.
                .min_by_key(|(_, message)| message.kind),
        }
        .map(|(at, _)| at)
    }
}

/// What a queue is, and how full.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stat {
    pub header: Header,
    pub messages: usize,
    pub bytes: usize,
    pub capacity: usize,
    pub sent: Last,
    pub received: Last,
}

impl Queue {
    fn new() -> Queue {
        Queue {
            state: Lock::new(
                "System V message queue",
                State {
                    messages: VecDeque::new(),
                    bytes: 0,
                    capacity: BYTES_MAX,
                    sent: Last::default(),
                    received: Last::default(),
                    removed: false,
                },
            ),
            readers: WaitQueue::new(WaitKind::Pipe),
            writers: WaitQueue::new(WaitKind::Pipe),
        }
    }

    fn stat(&self, header: Header) -> Stat {
        let state = self.state.lock();
        Stat {
            header,
            messages: state.messages.len(),
            bytes: state.bytes,
            capacity: state.capacity,
            sent: state.sent,
            received: state.received,
        }
    }
}

impl State {
    /// Put the message in, if there is room.
    fn put(&mut self, pid: usize, message: &mut Option<Message>) -> Result<Option<()>, Error> {
        let len = message.as_ref().map_or(0, |message| message.data.len());
        if self.bytes + len > self.capacity || self.messages.len() >= MESSAGES_MAX {
            return Ok(None);
        }
        self.messages.try_reserve(1).map_err(|_| Error::NoMemory)?;
        self.messages.extend(message.take());
        self.bytes += len;
        self.sent = Last::now(pid);
        Ok(Some(()))
    }

    /// Take the message `pick` wants, if there is one and it has `max` bytes
    /// at most, or may be cut.
    fn take(
        &mut self,
        pid: usize,
        pick: Pick,
        (max, cut): (usize, bool),
    ) -> Result<Option<Message>, Error> {
        let Some(at) = pick.find(&self.messages) else {
            return Ok(None);
        };
        if self.messages[at].data.len() > max && !cut {
            return Err(Error::TooBig);
        }
        let Some(mut message) = self.messages.remove(at) else {
            return Ok(None);
        };
        self.bytes -= message.data.len();
        self.received = Last::now(pid);
        message.data.truncate(max);
        Ok(Some(message))
    }
}

/// The id of the queue with `get.key`, or of a new one.
pub fn get(caller: Id, get: &Get) -> Result<i32, Error> {
    table::get(&QUEUES, caller, get, |_| Ok(()), || Ok(Queue::new()))
}

/// Put `message` in the queue. While there is no room: wait `until` then, or
/// refuse at once without one.
pub fn send(caller: Id, id: i32, message: Message, until: Option<Until>) -> Result<(), Error> {
    if message.kind < 1 || message.data.len() > SIZE_MAX {
        return Err(Error::Invalid);
    }
    let mut message = Some(message);
    let (pid, refused) = (caller_pid(), (until, Error::WouldBlock));
    let ((), queue) = attempt((caller, id, ALTER), refused, Side::Writer, |state| {
        state.put(pid, &mut message)
    })?;
    queue.readers.notify_all();
    Ok(())
}

/// Take the message `pick` wants out of the queue. `fits` is how many bytes it
/// may have, and whether one with more is cut. While there is none: wait `until`
/// then, or refuse at once without one.
pub fn receive(
    caller: Id,
    id: i32,
    pick: Pick,
    fits: (usize, bool),
    until: Option<Until>,
) -> Result<Message, Error> {
    let (pid, refused) = (caller_pid(), (until, Error::NoMessage));
    let (message, queue) = attempt((caller, id, READ), refused, Side::Reader, |state| {
        state.take(pid, pick, fits)
    })?;
    queue.writers.notify_all();
    Ok(message)
}

/// Whom a caller waits among.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Reader,
    Writer,
}

/// Do `attempt` on the queue `id`, as long as `caller` may do `want` with it,
/// until it gives something; wait in between, or answer the error if there is no
/// `until`. Gives the queue too, for its other side to be woken.
fn attempt<R>(
    (caller, id, want): (Id, i32, u16),
    (until, refused): (Option<Until>, Error),
    side: Side,
    mut attempt: impl FnMut(&mut State) -> Result<Option<R>, Error>,
) -> Result<(R, Arc<Queue>), Error> {
    let me = task::current();
    let queue = table::open(&QUEUES, caller, id, want)?;
    let waiting = match side {
        Side::Reader => &queue.readers,
        Side::Writer => &queue.writers,
    };
    let mut interrupted = false;
    loop {
        if interrupted && task::signal::killed(me) {
            // It would take a message along into its grave.
            return Err(Error::Interrupted);
        }
        let done = {
            let mut state = queue.state.lock();
            if state.removed {
                return Err(Error::Removed);
            }
            attempt(&mut state)?
        };
        if let Some(done) = done {
            return Ok((done, queue));
        }
        let deadline = until.ok_or(refused)?.next_step().ok_or(Error::TimedOut)?;
        if interrupted || task::signal::wait_interrupted(me) {
            return Err(Error::Interrupted);
        }
        // Interrupts are off, so nothing comes between the attempt and the
        // park.
        interrupted = waiting.wait_ns(me, deadline) == WakeReason::Interrupted;
        // Gone is not refused, and is told above.
        if !queue.state.lock().removed {
            table::open(&QUEUES, caller, id, want)?;
        }
    }
}

/// What the queue is.
pub fn stat(caller: Id, which: Which) -> Result<Stat, Error> {
    let (header, queue) = table::inspect(&QUEUES, caller, which)?;
    Ok(queue.stat(header))
}

/// Every queue there is.
pub fn list(caller: Id) -> Result<Vec<Stat>, Error> {
    let queues = table::list(&QUEUES, caller)?;
    Ok(queues
        .into_iter()
        .map(|(header, queue)| queue.stat(header))
        .collect())
}

/// Give the queue another owner, group and mode, and another capacity if one
/// is given.
pub fn hand_over(
    caller: Id,
    id: i32,
    owner: (u32, u32),
    mode: u16,
    capacity: Option<usize>,
) -> Result<(), Error> {
    if capacity.is_some_and(|capacity| capacity > BYTES_MAX) {
        // First whether the caller may change it at all.
        super::judge_for(caller, ALTER)?;
        table::manage(&mut QUEUES.lock(), caller, id)?;
        return Err(Error::NotPermitted);
    }
    let queue = table::hand_over(&QUEUES, caller, id, owner, mode)?;
    if let Some(capacity) = capacity {
        queue.state.lock().capacity = capacity;
    }
    // Who waits looks again: there may be room, or no right any more.
    queue.writers.notify_all();
    queue.readers.notify_all();
    Ok(())
}

/// Have the queue hold `capacity` bytes at most, for its owner.
pub fn set_capacity(caller: Id, id: i32, capacity: usize) -> Result<(), Error> {
    super::judge_for(caller, ALTER)?;
    let queue = {
        let mut table = QUEUES.lock();
        let entry = table::manage(&mut table, caller, id)?;
        if capacity > BYTES_MAX {
            return Err(Error::NotPermitted);
        }
        entry.header.changed = wallclock::unix_secs();
        Arc::clone(&entry.object)
    };
    queue.state.lock().capacity = capacity;
    queue.writers.notify_all();
    Ok(())
}

/// Take the queue away, messages and all. Whoever waits for it is told.
pub fn remove(caller: Id, id: i32) -> Result<(), Error> {
    let queue = table::remove(&QUEUES, caller, id)?;
    queue.state.lock().removed = true;
    queue.writers.notify_all();
    queue.readers.notify_all();
    Ok(())
}

/// What all queues take.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Usage {
    pub queues: usize,
    /// The highest place of one.
    pub highest: usize,
    pub messages: usize,
    pub bytes: usize,
}

pub fn usage(caller: Id) -> Result<Usage, Error> {
    let (queues, highest) = table::usage(&QUEUES, caller)?;
    let all: Vec<Arc<Queue>> = {
        let table = QUEUES.lock();
        table
            .iter()
            .map(|entry| Arc::clone(&entry.object))
            .collect()
    };
    let (mut messages, mut bytes) = (0, 0);
    for queue in all {
        let state = queue.state.lock();
        messages += state.messages.len();
        bytes += state.bytes;
    }
    Ok(Usage {
        queues,
        highest,
        messages,
        bytes,
    })
}
