//! `mq_notify`: one process is told, once, that a message came to an empty
//! queue nobody was waiting on.

use super::{Error, Queue};
use crate::mem::AddressSpace;
use crate::task::itimer::live_thread;
use crate::task::signal::{self, SigInfo};
use crate::task::{self};

/// How the process is told.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// Not at all; the registration is only used up.
    Nothing,
    Signal {
        signo: u8,
        value: u64,
    },
}

/// Who is told. The address space stands for the process: it ends with it, and
/// with the program it runs, which also ends the registration
/// ([`super::forget`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Registration {
    process: AddressSpace,
    thread: usize,
    event: Event,
}

impl Registration {
    /// Tell the process; `current` sent the message.
    pub(super) fn fire(self) {
        let Event::Signal { signo, value } = self.event else {
            return;
        };
        if let Some(thread) = live_thread(self.process, self.thread) {
            let sender = crate::ipc::credentials::of(task::current());
            let pid = task::linuxstate::tgid();
            let info = SigInfo::message_queue(pid, sender.uid, value);
            // It asked for the signal, so whoever sends may cause it.
            signal::send_timer(thread, signo, info, false);
        }
    }

    fn alive(&self) -> bool {
        live_thread(self.process, self.thread).is_some()
    }
}

/// The calling process.
fn process() -> Option<AddressSpace> {
    task::aspace_of(task::current())
}

impl Queue {
    /// Have the calling process told of the next message that finds the queue
    /// empty. One process at a time; one that is gone does not count.
    pub fn register(&self, event: Event) -> Result<(), Error> {
        let process = process().ok_or(Error::Invalid)?;
        // The signal may be sent from another process's call, where the state
        // it goes into must be there.
        signal::ensure_process(process);
        let held = self.state.lock().registration;
        if held.is_some_and(|held| held.alive()) {
            return Err(Error::Busy);
        }
        let mut state = self.state.lock();
        if state.registration != held {
            return Err(Error::Busy);
        }
        state.registration = Some(Registration {
            process,
            thread: task::current(),
            event,
        });
        Ok(())
    }

    /// Take the calling process's registration back, if it has one: it asks
    /// for it, or closes a descriptor of the queue.
    pub fn unregister(&self) {
        if let Some(process) = process() {
            self.unregister_process(process);
        }
    }

    pub(super) fn unregister_process(&self, process: AddressSpace) {
        let mut state = self.state.lock();
        if state
            .registration
            .is_some_and(|held| held.process == process)
        {
            state.registration = None;
        }
    }

    /// Whether the process of `aspace` is to be told.
    #[cfg(lazyos_tests)]
    pub fn registered(&self, aspace: AddressSpace) -> bool {
        let registration = self.state.lock().registration;
        registration.is_some_and(|held| held.process == aspace)
    }
}
