//! POSIX message queues (docs/architecture/message-queues.md): named, bounded,
//! ordered by priority, kept until somebody removes them.
//!
//! One object, two ways in. Linux programs hold a [`File`] in their descriptor
//! table (`process::linux::mqueue`); programs that speak Messenger name the
//! queue in each call of `os.lazy.mqueue.v1` (`ipc::kernel_services::mqueue`).
//! Both come through [`open`], which is where permission is judged, and both
//! send and receive with the same functions.
//!
//! A queue reserves the room for its messages from its owner's share when it
//! is made, so a send never fails for want of memory somebody else took.
//!
//! Locking: the registry and a queue's state are [`Lock`]s, never held
//! together, across a wait or a wake. A [`Queue`] is never dropped under the
//! registry's: its end takes that lock.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::fs::vfs::Id;
use crate::ipc::pipe::{POLLIN, POLLOUT};
use crate::sync::lock::Lock;
use crate::task::wait::WaitQueue;
use crate::task::{self, WaitKind, WakeReason};

mod names;
mod notify;
mod until;

pub use names::{forget, inspect, list, open, remove, Create, Info};
#[cfg(lazyos_tests)]
pub use names::{usage, QUEUES_MAX, USER_BYTES, USER_QUEUES};
pub use notify::{Event, Registration};
pub use until::Until;

/// Priorities are `0..PRIORITIES`; a higher one is received first.
pub const PRIORITIES: u32 = 32768;
/// What a queue holds when its maker does not say, and the most it may say:
/// Linux's defaults for programs without privilege.
pub const MESSAGES_MAX: usize = 10;
pub const SIZE_MAX: usize = 8192;

/// Why an operation on a queue was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// No queue of that name.
    NotFound,
    /// There is one already.
    Exists,
    /// The queue's mode, or the name, does not allow it.
    Access,
    /// Only the owner may; or the caller's label does not cover queues.
    NotPermitted,
    /// A bad name, size or priority.
    Invalid,
    NameTooLong,
    /// The system has all the queues it may.
    NoSpace,
    /// The caller's share is used up, of bytes or of queues.
    Quota,
    /// A message longer than the queue takes, or a buffer shorter.
    Size,
    /// Full or empty, and the caller does not wait.
    WouldBlock,
    TimedOut,
    Interrupted,
    /// Another process is to be told already.
    Busy,
}

/// A message as it was sent.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Message {
    pub priority: u32,
    pub data: Vec<u8>,
}

struct State {
    /// Highest priority first, and the oldest first within one. Room for all
    /// was taken when the queue was made.
    messages: VecDeque<Message>,
    /// Receivers parked with no message meant for them yet, and those a
    /// message came for that have not run since. A message that finds one of
    /// the first is not news to anybody else ([`notify`]).
    receivers: usize,
    promised: usize,
    /// Who is told when a message comes to the empty queue.
    registration: Option<Registration>,
    /// Messages sent and received so far: freshness for edge-triggered `epoll`.
    changes: u64,
}

/// A message queue.
pub struct Queue {
    info: Info,
    state: Lock<State>,
    readers: WaitQueue,
    writers: WaitQueue,
}

impl Queue {
    fn new(info: Info) -> Queue {
        Queue {
            state: Lock::new(
                "message queue",
                State {
                    messages: VecDeque::with_capacity(info.messages),
                    receivers: 0,
                    promised: 0,
                    registration: None,
                    changes: 0,
                },
            ),
            info,
            readers: WaitQueue::new(WaitKind::Pipe),
            writers: WaitQueue::new(WaitKind::Pipe),
        }
    }

    pub fn info(&self) -> &Info {
        &self.info
    }

    /// How many messages wait to be received.
    pub fn len(&self) -> usize {
        self.state.lock().messages.len()
    }

    /// Receivers parked on the empty queue.
    #[cfg(lazyos_tests)]
    pub fn receivers(&self) -> usize {
        self.state.lock().receivers
    }

    /// Put a message in, after those of its priority. While the queue is full:
    /// wait `until` then, or refuse at once without one.
    pub fn send(&self, message: Message, until: Option<Until>) -> Result<(), Error> {
        if message.priority >= PRIORITIES {
            return Err(Error::Invalid);
        }
        if message.data.len() > self.info.size {
            return Err(Error::Size);
        }
        let mut message = Some(message);
        let news = self.attempt(&self.writers, false, until, |state| {
            if state.messages.len() >= self.info.messages {
                return None;
            }
            message.take().map(|message| state.put(message))
        })?;
        if let Some(registration) = news {
            registration.fire();
        }
        self.readers.notify_all();
        task::notify_poll_key(self.poll_key());
        Ok(())
    }

    /// Take the oldest message of the highest priority. While there is none:
    /// wait `until` then, or refuse at once without one.
    pub fn receive(&self, until: Option<Until>) -> Result<Message, Error> {
        let message = self.attempt(&self.readers, true, until, |state| {
            let message = state.messages.pop_front()?;
            state.changes += 1;
            Some(message)
        })?;
        self.writers.notify_all();
        task::notify_poll_key(self.poll_key());
        Ok(message)
    }

    /// Do `attempt` under the lock until it gives something, parked on `queue`
    /// in between.
    fn attempt<R>(
        &self,
        queue: &WaitQueue,
        receiving: bool,
        until: Option<Until>,
        mut attempt: impl FnMut(&mut State) -> Option<R>,
    ) -> Result<R, Error> {
        let me = task::current();
        let mut interrupted = false;
        loop {
            if interrupted && task::signal::killed(me) {
                // It would take a message along into its grave.
                if receiving {
                    self.leave_behind();
                }
                return Err(Error::Interrupted);
            }
            // Also after a signal: a message may have come to a receiver since,
            // and its sender told nobody else of it.
            let done = attempt(&mut self.state.lock());
            if let Some(done) = done {
                return Ok(done);
            }
            let until = until.ok_or(Error::WouldBlock)?;
            let deadline = until.next_step().ok_or(Error::TimedOut)?;
            // A signal that came while this task was awake, to look at the
            // clock or for a message somebody else took, woke nobody.
            if interrupted || task::signal::wait_forestalled(me) {
                return Err(Error::Interrupted);
            }
            // Interrupts are off, so nothing comes between the attempt and the
            // park.
            if receiving {
                self.state.lock().receivers += 1;
            }
            interrupted = queue.wait_ns(me, deadline) == WakeReason::Interrupted;
            if receiving {
                self.state.lock().receiver_is_back();
            }
        }
    }

    /// A receiver goes without the message that may have come for it. If no
    /// other is there to take it, it is news after all.
    fn leave_behind(&self) {
        let news = {
            let mut state = self.state.lock();
            let taken = state.receivers > 0 || state.promised >= state.messages.len();
            if taken {
                None
            } else {
                state.registration.take()
            }
        };
        if let Some(registration) = news {
            registration.fire();
        }
    }

    /// Readiness, and a count that moves with every send and receive.
    fn poll_gen(&self, events: u16) -> (u16, u64) {
        let state = self.state.lock();
        let mut ready = 0;
        if !state.messages.is_empty() {
            ready |= POLLIN;
        }
        if state.messages.len() < self.info.messages {
            ready |= POLLOUT;
        }
        (ready & events, state.changes)
    }

    fn poll_key(&self) -> u64 {
        self as *const Queue as u64
    }
}

impl State {
    /// Queue `message`, and say whom to tell of it.
    fn put(&mut self, message: Message) -> Option<Registration> {
        let waiting = self.messages.len();
        let after = self
            .messages
            .partition_point(|other| other.priority >= message.priority);
        self.messages.insert(after, message);
        self.changes += 1;
        if waiting < self.promised {
            // For a receiver on its way whose message another one took.
            return None;
        }
        if self.receivers > 0 {
            self.receivers -= 1;
            self.promised += 1;
            return None;
        }
        // News if what was there is all promised to receivers on their way.
        if waiting == self.promised {
            self.registration.take()
        } else {
            None
        }
    }

    /// A receiver that was parked runs again. Which one a message was promised
    /// to does not matter: whoever comes first takes it.
    fn receiver_is_back(&mut self) {
        if self.promised > 0 {
            self.promised -= 1;
        } else {
            self.receivers = self.receivers.saturating_sub(1);
        }
    }
}

/// An open queue, as descriptors share it: `dup` and `fork` keep one.
pub struct File {
    queue: Arc<Queue>,
    read: bool,
    write: bool,
    nonblock: AtomicBool,
}

impl File {
    /// Open the queue `name` as `id`, or make it ([`open`]), and say whether
    /// it was made.
    pub fn open(
        id: Id,
        name: &str,
        (read, write): (bool, bool),
        create: Option<Create>,
    ) -> Result<(File, bool), Error> {
        let (queue, made) = open(id, name, (read, write), create)?;
        let file = File {
            queue,
            read,
            write,
            nonblock: AtomicBool::new(false),
        };
        Ok((file, made))
    }

    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    pub fn readable(&self) -> bool {
        self.read
    }

    pub fn writable(&self) -> bool {
        self.write
    }

    /// `O_NONBLOCK` of the open file description.
    pub fn nonblock(&self) -> bool {
        self.nonblock.load(Ordering::Acquire)
    }

    pub fn set_nonblock(&self, on: bool) {
        self.nonblock.store(on, Ordering::Release);
    }

    /// `poll` revents and the freshness counter of edge-triggered `epoll`.
    pub fn poll_gen(&self, events: u16) -> (u16, u64) {
        self.queue.poll_gen(events)
    }

    /// The key its waiters are woken by.
    pub fn poll_key(&self) -> u64 {
        self.queue.poll_key()
    }
}
