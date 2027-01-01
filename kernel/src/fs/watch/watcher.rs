//! The object behind an `inotify` descriptor.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use super::table::{self, Refused, Wish, TABLE};
use super::{Event, ALL};
use crate::fs::nodes::{abi_canonical, abi_fs_arc, same_instance};
use crate::fs::vfs::{FileKind, FsError, Id, READ};
use crate::fs::{abi_check, abi_stat, hidden, openfile};
use crate::ipc::pipe::POLLIN;
use crate::task::wait::WaitQueue;
use crate::task::{self, WaitKind, WakeReason};

/// Why a call on a watcher failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    File(FsError),
    /// No such mark.
    Invalid,
    /// The file has a mark already.
    Exists,
    /// The user has all the watchers, or marks, it may.
    TooMany,
    /// The oldest event does not fit.
    TooSmall,
    /// Nothing happened yet.
    WouldBlock,
    TimedOut,
    Interrupted,
}

/// How long to wait for an event.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Wait {
    No,
    Forever,
    /// Until this time on the monotonic clock, in nanoseconds.
    Until(u64),
}

/// What [`Watcher::add`] is to do.
#[derive(Clone, Copy, Default, Debug)]
pub struct Add {
    /// The events asked for, of [`ALL`].
    pub mask: u32,
    /// End with the first event.
    pub once: bool,
    /// Ask for these besides what the mark asks for already.
    pub add: bool,
    /// Refuse if there is a mark already.
    pub fresh: bool,
    /// Refuse what is no directory.
    pub only_dir: bool,
}

/// Run between an add's look at a file and its mark (the suite).
#[cfg(lazyos_tests)]
pub static BEFORE_MARK: crate::task::relax::YieldMutex<Option<fn()>> =
    crate::task::relax::YieldMutex::named("before-mark", None);

#[cfg(lazyos_tests)]
fn before_mark() {
    let hook = *BEFORE_MARK.lock();
    if let Some(hook) = hook {
        hook();
    }
}

/// Marks on files, and the events of them.
pub struct Watcher {
    number: u64,
    readers: WaitQueue,
    nonblock: AtomicBool,
}

impl Watcher {
    /// A watcher with no marks, on `id`'s account.
    pub fn open(id: Id) -> Result<Arc<Watcher>, Error> {
        let make = |number| {
            Arc::new(Watcher {
                number,
                readers: WaitQueue::new(WaitKind::Pipe),
                nonblock: AtomicBool::new(false),
            })
        };
        TABLE.lock().open(id.uid, make).ok_or(Error::TooMany)
    }

    /// Mark the file at the link-free `path`, which `id` must be able to read.
    /// The answer is the mark's number.
    pub fn add(&self, id: Id, path: &str, add: Add) -> Result<i32, Error> {
        if hidden::refuse_reserved(path).is_err() {
            return Err(Error::File(FsError::NotFound));
        }
        // No rename puts another file under the name between the look at it and
        // the mark.
        let _names = openfile::names_shared(path).map_err(Error::File)?;
        let judged = abi_fs_arc(path);
        let meta = match abi_check(id, path, READ) {
            // A link itself, which whoever reaches it may read.
            Err(FsError::Loop) => abi_stat(id, path),
            judged => judged,
        }
        .map_err(Error::File)?;
        if add.only_dir && meta.kind != FileKind::Dir {
            return Err(Error::File(FsError::NotDir));
        }
        let wish = Wish {
            mask: add.mask & ALL,
            once: add.once,
            add: add.add,
            fresh: add.fresh,
        };
        let key = abi_canonical(path);
        #[cfg(lazyos_tests)]
        before_mark();
        let watch = TABLE.lock().mark(self.number, &key, wish);
        let (watch, new) = watch.map_err(|refused| match refused {
            Refused::Exists => Error::Exists,
            Refused::Full => Error::TooMany,
        })?;
        // An unmount, or a mount over it, ends the marks it finds. A new one
        // that came too late for that is on a name of whatever is there now; an
        // older one is still to be found, and told.
        if same_instance(judged, abi_fs_arc(path)).is_err() {
            if new {
                TABLE.lock().forget(self.number, watch);
            }
            return Err(Error::File(FsError::NotFound));
        }
        Ok(watch)
    }

    /// Take a mark away.
    pub fn remove(&self, watch: i32) -> Result<(), Error> {
        if !TABLE.lock().remove(self.number, watch) {
            return Err(Error::Invalid);
        }
        // `IGNORED` came.
        self.wake();
        Ok(())
    }

    /// The oldest events, as long as `fits` takes them; at least one.
    pub fn read(
        &self,
        wait: Wait,
        mut fits: impl FnMut(&Event) -> bool,
    ) -> Result<Vec<Event>, Error> {
        loop {
            // Interrupts are off, so nothing comes between this and the park.
            let (events, any) = TABLE.lock().take(self.number, &mut fits);
            if !events.is_empty() {
                return Ok(events);
            }
            if any {
                return Err(Error::TooSmall);
            }
            let deadline = match wait {
                Wait::No => return Err(Error::WouldBlock),
                Wait::Forever => None,
                Wait::Until(end) if end <= crate::arch::time::monotonic_ns() => {
                    return Err(Error::TimedOut)
                }
                Wait::Until(end) => Some(end),
            };
            // A signal that came while this task was awake woke nobody.
            if task::signal::wait_interrupted(task::current()) {
                return Err(Error::Interrupted);
            }
            match self.readers.wait_ns(task::current(), deadline) {
                WakeReason::Interrupted => return Err(Error::Interrupted),
                WakeReason::Woken | WakeReason::TimedOut => {}
            }
        }
    }

    /// Look at the events that wait.
    pub fn look(&self, each: impl FnMut(&Event)) {
        TABLE.lock().look(self.number, each);
    }

    /// Events came.
    pub(super) fn wake(&self) {
        self.readers.notify_all();
        task::notify_poll_key(self.poll_key());
    }

    /// `poll` revents and the freshness counter of edge-triggered `epoll`.
    pub fn poll_gen(&self, events: u16) -> (u16, u64) {
        let (ready, count) = TABLE.lock().ready(self.number);
        (if ready { events & POLLIN } else { 0 }, count)
    }

    /// The key its waiters are woken by.
    pub fn poll_key(&self) -> u64 {
        self as *const Watcher as u64
    }

    /// `O_NONBLOCK` of the open file description.
    pub fn nonblock(&self) -> bool {
        self.nonblock.load(Ordering::Acquire)
    }

    pub fn set_nonblock(&self, on: bool) {
        self.nonblock.store(on, Ordering::Release);
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        table::close(self.number);
    }
}
