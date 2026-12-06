//! A filesystem instance's names lock: shared by every operation that walks
//! its permissions and then calls the filesystem by path, exclusive for the
//! operations that take a name away or move one (`unlink`, `rename`, `rmdir`,
//! `link`, held by their callers in `fs`).
//!
//! Every filesystem with one needs it: between an operation's walk and its
//! call (the walk takes the mount table per component, the call takes it
//! again or, for one called with the table released, not at all), a rename
//! could put another file under the name it checked, and an open could
//! register after an unlink decided the file was not open (`openfile`).
//! Holding it shared from the walk through the call orders every such
//! operation wholly before or after a name change.
//!
//! Nested holds by one task are granted at once (an unlink decides whether
//! the file is open by looking up names, an open looks its path up again),
//! so it never waits for itself. A waiting writer keeps new readers out, so
//! a stream of reads cannot starve a rename. Order: before either mount
//! table, which is before an ext2 gate.
//!
//! Rule: take it exclusive before any shared hold, never shared first and
//! then exclusive. Two tasks upgrading at once would each wait for the
//! other's shared hold; a debug build asserts it.
//!
//! Which task holds which lock exclusive is also recorded ([`WRITERS`]): a
//! name change that decided about open files under one instance's lock must
//! not go on to change a name on another instance that a mount change put
//! at its path ([`NamesLock::other_held_exclusive`]).
//!
//! [`Filesystem::calls_unlocked`]: super::Filesystem::calls_unlocked

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::Filesystem;
use crate::task::relax::{Yield, YieldMutex};

/// The outermost exclusive holds: (task, lock address).
static WRITERS: YieldMutex<Vec<(usize, usize)>> = YieldMutex::named("names-writers", Vec::new());

/// Who holds a [`NamesLock`].
struct Holders {
    /// The exclusive holder and how deep it holds.
    writer: Option<(usize, u32)>,
    /// Shared holders, one entry per hold (a task may hold it nested).
    readers: Vec<usize>,
    /// Tasks waiting to hold it exclusive.
    writers_waiting: usize,
}

pub struct NamesLock {
    holders: YieldMutex<Holders>,
}

impl NamesLock {
    pub const fn new() -> NamesLock {
        NamesLock {
            holders: YieldMutex::named(
                "names",
                Holders {
                    writer: None,
                    readers: Vec::new(),
                    writers_waiting: 0,
                },
            ),
        }
    }

    fn shared(&self) {
        let me = crate::task::current();
        loop {
            {
                let mut holders = self.holders.lock();
                let nested = holders.readers.contains(&me)
                    || holders.writer.is_some_and(|(writer, _)| writer == me);
                if nested || (holders.writer.is_none() && holders.writers_waiting == 0) {
                    holders.readers.push(me);
                    return;
                }
            }
            <Yield as spin::RelaxStrategy>::relax();
        }
    }

    fn exclusive(&self) {
        let me = crate::task::current();
        let mut waiting = false;
        loop {
            {
                let mut holders = self.holders.lock();
                if let Some((writer, depth)) = holders.writer.as_mut() {
                    if *writer == me {
                        *depth += 1;
                        return;
                    }
                }
                // Readers that are this task alone are its own holds; an
                // upgrade breaks the rule above (see the module docs).
                debug_assert!(
                    !holders.readers.contains(&me),
                    "names: shared hold upgraded to exclusive"
                );
                let free = holders.writer.is_none() && holders.readers.iter().all(|&r| r == me);
                if free {
                    holders.writer = Some((me, 1));
                    if waiting {
                        holders.writers_waiting -= 1;
                    }
                    drop(holders);
                    WRITERS.lock().push((me, self.address()));
                    return;
                }
                if !waiting {
                    holders.writers_waiting += 1;
                    waiting = true;
                }
            }
            <Yield as spin::RelaxStrategy>::relax();
        }
    }

    fn release_shared(&self) {
        let me = crate::task::current();
        let mut holders = self.holders.lock();
        if let Some(at) = holders.readers.iter().rposition(|&r| r == me) {
            holders.readers.swap_remove(at);
        }
    }

    fn release_exclusive(&self) {
        let mut holders = self.holders.lock();
        let Some((writer, depth)) = holders.writer.as_mut() else {
            return;
        };
        *depth -= 1;
        if *depth > 0 {
            return;
        }
        let writer = *writer;
        holders.writer = None;
        drop(holders);
        let mut writers = WRITERS.lock();
        let entry = (writer, self.address());
        if let Some(at) = writers.iter().position(|held| *held == entry) {
            writers.swap_remove(at);
        }
    }

    fn address(&self) -> usize {
        self as *const NamesLock as usize
    }

    /// Whether the current task holds another names lock than this one
    /// exclusive, and not this one: a name change it decided on under that
    /// lock has reached this instance through a mount change.
    pub fn other_held_exclusive(&self) -> bool {
        let me = crate::task::current();
        let writers = WRITERS.lock();
        let mine = |held: &&(usize, usize)| held.0 == me;
        let mut held = writers.iter().filter(mine);
        let this = self.address();
        let any = held.clone().next().is_some();
        any && !held.any(|&(_, lock)| lock == this)
    }

    /// Whether anybody holds it (the suite's leak check).
    #[cfg(lazyos_tests)]
    pub fn idle_for_test(&self) -> bool {
        let holders = self.holders.lock();
        holders.writer.is_none() && holders.readers.is_empty() && holders.writers_waiting == 0
    }
}

impl Default for NamesLock {
    fn default() -> Self {
        NamesLock::new()
    }
}

/// A hold of a filesystem's [`NamesLock`]; it keeps the filesystem alive.
pub struct NamesGuard {
    fs: Arc<dyn Filesystem>,
    exclusive: bool,
}

impl NamesGuard {
    /// Hold `fs`'s names shared, if it has a names lock. A filesystem
    /// called with the table held needs it too: the walk takes the table per
    /// component and the call takes it again, so another task's rename can
    /// come in between whenever one of those takes parks.
    pub fn shared(fs: Arc<dyn Filesystem>) -> Option<NamesGuard> {
        fs.names()?.shared();
        Some(NamesGuard {
            fs,
            exclusive: false,
        })
    }

    /// Hold `fs`'s names exclusive, if it has a names lock.
    pub fn exclusive(fs: Arc<dyn Filesystem>) -> Option<NamesGuard> {
        fs.names()?.exclusive();
        Some(NamesGuard {
            fs,
            exclusive: true,
        })
    }
}

impl Drop for NamesGuard {
    fn drop(&mut self) {
        if let Some(names) = self.fs.names() {
            if self.exclusive {
                names.release_exclusive();
            } else {
                names.release_shared();
            }
        }
    }
}
