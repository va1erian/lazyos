//! FIFOs that somebody has open (docs/architecture/fifos.md): which pipe a
//! node's openers share, what an open waits for, and the open file
//! description a descriptor carries.
//!
//! The filesystem holds only the node. The first open of a node makes a
//! [`Fifo`], a pipe like `pipe(2)`'s, and every later open of the same node
//! joins it; the last close drops it and whatever was still in it. Nodes are
//! told apart by [`FifoNode::key`], never by path.
//!
//! As in `pipe.rs`, a caller runs with interrupts off inside its syscall, so
//! "look, register, park" cannot miss a notifier.

use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::pipe::{self, End, Pipe, POLLHUP};
use crate::fs::vfs::{FifoNode, FsError, Meta, NodeId};
use crate::sync::lock::Lock;
use crate::task::wait::WaitQueue;
use crate::task::{self, Fd, WaitKind, WakeReason};

/// What tells one FIFO from another.
type Key = (usize, NodeId);

/// The FIFOs somebody has open, at most one per node. Short: each one has a
/// pipe, and `pipe::MAX_PIPES` bounds those.
static OPEN: Lock<Vec<(Key, Weak<Fifo>)>> = Lock::new("ipc::fifo::OPEN", Vec::new());

/// Why an open failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// A non-blocking open for writing with nobody reading (`-ENXIO`).
    NoReader,
    /// A signal ended the wait for the other side (`-EINTR`).
    Interrupted,
    /// Too many pipes are open (`-ENFILE`).
    TooMany,
    /// The caller has no free descriptor (`-EMFILE`).
    NoDescriptor,
}

/// Which ends an open asks for. None (`O_PATH`) looks at the node only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ends {
    pub read: bool,
    pub write: bool,
}

/// One FIFO with at least one open description.
struct Fifo {
    key: Key,
    pipe: Arc<Pipe>,
    /// Opens for reading and for writing so far. A waiting open looks at
    /// these, not at who is there now: the other side may have come and gone
    /// before the waiter ran.
    read_opens: AtomicU64,
    write_opens: AtomicU64,
    /// Opens waiting for the other side.
    joined: WaitQueue,
}

impl Fifo {
    /// The FIFO of `node`, made if nobody has it open.
    fn of(node: &FifoNode) -> Result<Arc<Fifo>, Error> {
        let key = node.key();
        let known = find(&OPEN.lock(), &key);
        if let Some(fifo) = known {
            return Ok(fifo);
        }
        // Allocated with no lock held; dropped the same way if another task
        // was first.
        let fresh = Arc::new(Fifo {
            key,
            pipe: Pipe::new().ok_or(Error::TooMany)?,
            read_opens: AtomicU64::new(0),
            write_opens: AtomicU64::new(0),
            joined: WaitQueue::new(WaitKind::Pipe),
        });
        let mut open = OPEN.lock();
        if let Some(fifo) = find(&open, &key) {
            drop(open);
            return Ok(fifo);
        }
        open.push((key, Arc::downgrade(&fresh)));
        drop(open);
        Ok(fresh)
    }

    fn opens(&self, end: End) -> &AtomicU64 {
        match end {
            End::Read => &self.read_opens,
            End::Write => &self.write_opens,
        }
    }

    fn present(&self, end: End) -> bool {
        match end {
            End::Read => self.pipe.readers() > 0,
            End::Write => self.pipe.writers() > 0,
        }
    }

    /// Take `end` and tell whoever waits for it.
    fn join(&self, end: End) {
        self.pipe.join(end);
        self.opens(end).fetch_add(1, Ordering::AcqRel);
        self.joined.notify_all();
    }

    /// Wait until somebody has opened `end` since it was opened `before`
    /// times, unless somebody has it now.
    fn wait_for(&self, end: End, before: u64) -> Result<(), Error> {
        while !self.present(end) && self.opens(end).load(Ordering::Acquire) == before {
            match self.joined.wait(task::current(), None) {
                // The other side may have come before this task ran again. It
                // was let through, so this open must be there for it.
                WakeReason::Interrupted
                    if !self.present(end) && self.opens(end).load(Ordering::Acquire) == before =>
                {
                    return Err(Error::Interrupted)
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn find(open: &[(Key, Weak<Fifo>)], key: &Key) -> Option<Arc<Fifo>> {
    open.iter()
        .filter(|(known, _)| known == key)
        .find_map(|(_, fifo)| fifo.upgrade())
}

impl Drop for Fifo {
    /// The last description is gone. Another open may have registered a new
    /// FIFO for the node already: only dead entries go.
    fn drop(&mut self) {
        OPEN.lock()
            .retain(|(key, fifo)| *key != self.key || fifo.strong_count() > 0);
    }
}

/// FIFOs open now (test observable).
#[cfg(lazyos_tests)]
pub fn live() -> usize {
    OPEN.lock().len()
}

/// One open of a FIFO: what `dup` and `fork` share. Dropping the last
/// reference gives the ends back.
pub struct OpenFifo {
    /// `None` for an open with neither end: it holds no pipe, nor the bytes in
    /// one, so nobody at the FIFO can tell that it is there.
    fifo: Option<Arc<Fifo>>,
    node: FifoNode,
    /// As the node was when it was opened, for after its last name is gone.
    opened: Meta,
    /// The name it was opened by, for `/proc/<pid>/fd`; nothing resolves it.
    path: String,
    ends: Ends,
    nonblock: AtomicBool,
    /// How often the FIFO had been opened for writing when this open found no
    /// writer there. While that is still the count, no writer has hung up on
    /// this reader.
    unwritten: Option<u64>,
}

/// Open the FIFO `node`, which the caller may (`Vfs::open_fifo`), as a
/// descriptor of the caller's. Without `nonblock`, an open for one end waits
/// until the other one is opened.
///
/// The descriptor is taken first: the other side is let through the moment
/// this open joins, which a full table could not take back. Until the open is
/// done it holds a handle with neither end, which is all an `O_PATH` open is.
pub fn open_fd(
    node: FifoNode,
    opened: Meta,
    path: String,
    ends: Ends,
    nonblock: bool,
    cloexec: bool,
) -> Result<usize, Error> {
    let none = Ends {
        read: false,
        write: false,
    };
    let handle = Fd::Fifo {
        file: OpenFifo::open(node.clone(), opened, path.clone(), none, false)?,
    };
    let fd = task::fd_open(handle.clone()).ok_or(Error::NoDescriptor)?;
    task::fd_set_cloexec(fd, cloexec);
    if ends == none {
        return Ok(fd);
    }
    match OpenFifo::open(node, opened, path, ends, nonblock) {
        Ok(file) => {
            // Refused only if another thread closed the descriptor meanwhile:
            // then it is closed, as if that had come a moment later.
            task::fd_fulfil(fd, &handle, Fd::Fifo { file });
            Ok(fd)
        }
        Err(error) => {
            if task::fd_clone(fd).is_some_and(|held| held.same_file(&handle)) {
                task::fd_close(fd);
            }
            Err(error)
        }
    }
}

impl OpenFifo {
    /// One open of `node`, as [`open_fd`] describes it.
    fn open(
        node: FifoNode,
        opened: Meta,
        path: String,
        ends: Ends,
        nonblock: bool,
    ) -> Result<Arc<OpenFifo>, Error> {
        let mut file = OpenFifo {
            fifo: None,
            node,
            opened,
            path,
            ends,
            nonblock: AtomicBool::new(nonblock),
            unwritten: None,
        };
        if !ends.read && !ends.write {
            return Ok(Arc::new(file));
        }
        let fifo = if nonblock && ends.write && !ends.read {
            // Nobody has it open: no pipe is made to find that out.
            let known = find(&OPEN.lock(), &file.node.key());
            known
                .filter(|fifo| fifo.present(End::Read))
                .ok_or(Error::NoReader)?
        } else {
            Fifo::of(&file.node)?
        };
        let reads = fifo.read_opens.load(Ordering::Acquire);
        let writes = fifo.write_opens.load(Ordering::Acquire);
        file.unwritten = (!ends.write && !fifo.present(End::Write)).then_some(writes);
        // The ends belong to the description at once, so an open that gives
        // up returns them by dropping it.
        file.fifo = Some(Arc::clone(&fifo));
        let file = Arc::new(file);
        if ends.read {
            fifo.join(End::Read);
        }
        if ends.write {
            fifo.join(End::Write);
        }
        if !nonblock && ends.read != ends.write {
            if ends.read {
                fifo.wait_for(End::Write, writes)?;
            } else {
                fifo.wait_for(End::Read, reads)?;
            }
        }
        Ok(file)
    }

    /// The pipe, if this description may use `end` of it.
    pub fn pipe(&self, end: End) -> Option<Arc<Pipe>> {
        let may = match end {
            End::Read => self.ends.read,
            End::Write => self.ends.write,
        };
        let fifo = self.fifo.as_ref().filter(|_| may)?;
        Some(Arc::clone(&fifo.pipe))
    }

    pub fn ends(&self) -> Ends {
        self.ends
    }

    /// Whether this is an `O_PATH` handle, or stands in for an open that waits.
    pub fn is_handle(&self) -> bool {
        self.fifo.is_none()
    }

    pub fn nonblock(&self) -> bool {
        self.nonblock.load(Ordering::Acquire)
    }

    pub fn set_nonblock(&self, on: bool) {
        self.nonblock.store(on, Ordering::Release);
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// The node's metadata. A FIFO without a name left has nobody to change
    /// it: what it was at the open, with no links.
    pub fn stat(&self) -> Result<Meta, FsError> {
        match self.node.stat() {
            Err(FsError::NotFound) => Ok(Meta {
                nlink: 0,
                ..self.opened
            }),
            found => found,
        }
    }

    /// The key `poll` waiters are woken by; 0, which is none, without a pipe.
    pub fn poll_key(&self) -> u64 {
        self.fifo
            .as_ref()
            .map_or(0, |fifo| Arc::as_ptr(&fifo.pipe) as u64)
    }

    /// `poll` revents and the freshness counter for `epoll`'s edges.
    pub fn poll_gen(&self, events: u16) -> (u16, u64) {
        let (mut revents, mut fresh) = (0, 0u64);
        let Some(fifo) = &self.fifo else {
            return (revents, fresh);
        };
        for (wanted, end) in [(self.ends.read, End::Read), (self.ends.write, End::Write)] {
            if wanted {
                let (found, events) = fifo.pipe.poll_gen(end, events);
                revents |= found;
                fresh = fresh.wrapping_add(events);
            }
        }
        if self.unwritten == Some(fifo.write_opens.load(Ordering::Acquire)) {
            revents &= !POLLHUP;
        }
        (revents, fresh)
    }

    /// Read what is there without waiting (the Messenger method).
    pub fn read_now(&self, dst: &mut [u8]) -> Result<usize, pipe::Error> {
        let pipe = self.pipe(End::Read).ok_or(pipe::Error::BadEnd)?;
        pipe.read(End::Read, dst, true)
    }

    /// Write without waiting (the Messenger method).
    pub fn write_now(&self, src: &[u8]) -> Result<usize, pipe::Error> {
        let pipe = self.pipe(End::Write).ok_or(pipe::Error::BadEnd)?;
        pipe.write(src, End::Write, true)
    }
}

impl Drop for OpenFifo {
    fn drop(&mut self) {
        let Some(fifo) = &self.fifo else { return };
        if self.ends.read {
            fifo.pipe.release(End::Read);
        }
        if self.ends.write {
            fifo.pipe.release(End::Write);
        }
    }
}
