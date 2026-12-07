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
//! Never wait for one instance's lock while holding another's: a task that
//! holds one gets another only if it is free at once, else [`FsError::Io`].
//! Two tasks each holding one and waiting for the other's would wait
//! forever (a rename from `/tmp` to `/home` beside one from `/home` to
//! `/tmp`), and with every caller of both volumes behind them; a waiting
//! writer, which keeps new readers out, closes such a cycle through shared
//! holds too. A rename across instances is refused before it
//! takes any (`EXDEV`). Another instance's lock exclusive while holding one
//! exclusive is refused even when free: a name change decided about open
//! files under one instance's lock must not reach another through a mount
//! change. Within one instance: take it exclusive before any shared hold,
//! never shared first and then exclusive (two tasks upgrading would wait for
//! each other; a debug build asserts it). A task being killed stops
//! waiting.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use super::{Filesystem, FsError};
use crate::task::relax::{Yield, YieldMutex};
use crate::task::MAX_TASKS;

/// Per task, the names holds it has on every instance (nested ones
/// counted): exclusive, and shared.
static EXCLUSIVE: [AtomicU32; MAX_TASKS] = [const { AtomicU32::new(0) }; MAX_TASKS];
static SHARED: [AtomicU32; MAX_TASKS] = [const { AtomicU32::new(0) }; MAX_TASKS];

/// Whether the current task is being killed (a waiting hold gives up).
fn dying() -> bool {
    #[cfg(lazyos_tests)]
    if DOOMED.load(Ordering::Relaxed) == crate::task::current() + 1 {
        return true;
    }
    crate::task::signal::fatal_pending()
}

/// The task (plus one; 0: none) the suite marks as being killed.
#[cfg(lazyos_tests)]
static DOOMED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// Mark `task` as being killed for its names waits, or nobody (the suite).
#[cfg(lazyos_tests)]
pub fn doom_for_test(task: Option<usize>) {
    DOOMED.store(task.map_or(0, |task| task + 1), Ordering::Relaxed);
}

/// Who holds a [`NamesLock`].
struct Holders {
    /// The exclusive holder and how deep it holds.
    writer: Option<(usize, u32)>,
    /// Shared holders, one entry per hold (a task may hold it nested). Its
    /// capacity stays once grown, so a hold allocates only past the most
    /// readers seen at once.
    readers: Vec<usize>,
    /// Tasks waiting to hold it exclusive.
    writers_waiting: usize,
}

impl Holders {
    /// How deep task `me` holds it exclusive (0: not).
    fn depth_of(&self, me: usize) -> u32 {
        match self.writer {
            Some((writer, depth)) if writer == me => depth,
            _ => 0,
        }
    }

    /// How many shared holds task `me` has on it.
    fn reads_of(&self, me: usize) -> u32 {
        self.readers.iter().filter(|&&r| r == me).count() as u32
    }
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

    /// Whether task `me` holds another instance's lock (`holders` are this
    /// one's).
    fn holds_elsewhere(holders: &Holders, me: usize) -> bool {
        EXCLUSIVE[me].load(Ordering::Relaxed) > holders.depth_of(me)
            || SHARED[me].load(Ordering::Relaxed) > holders.reads_of(me)
    }

    fn shared(&self) -> Result<(), FsError> {
        let me = crate::task::current();
        let mut elsewhere = None;
        loop {
            {
                let mut holders = self.holders.lock();
                let nested = holders.depth_of(me) > 0 || holders.readers.contains(&me);
                if nested || (holders.writer.is_none() && holders.writers_waiting == 0) {
                    holders.readers.push(me);
                    SHARED[me].fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                if *elsewhere.get_or_insert_with(|| Self::holds_elsewhere(&holders, me)) {
                    return Err(FsError::Io);
                }
            }
            if dying() {
                return Err(FsError::Io);
            }
            <Yield as spin::RelaxStrategy>::relax();
        }
    }

    /// Take it exclusive; a `killable` wait ends with `Io` when the task is
    /// being killed.
    fn exclusive(&self, killable: bool) -> Result<(), FsError> {
        let me = crate::task::current();
        {
            let mut holders = self.holders.lock();
            if let Some((writer, depth)) = holders.writer.as_mut() {
                if *writer == me {
                    *depth += 1;
                    EXCLUSIVE[me].fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
            }
            // Its own shared holds here are an upgrade (see the module
            // docs); any other hold is another instance's.
            let reads = holders.reads_of(me);
            debug_assert!(reads == 0, "names: shared hold upgraded to exclusive");
            let free = holders.writer.is_none() && holders.readers.iter().all(|&r| r == me);
            if EXCLUSIVE[me].load(Ordering::Relaxed) > 0 {
                return Err(FsError::Io);
            }
            if free {
                holders.writer = Some((me, 1));
                EXCLUSIVE[me].fetch_add(1, Ordering::Relaxed);
                return Ok(());
            }
            if SHARED[me].load(Ordering::Relaxed) > reads {
                return Err(FsError::Io);
            }
            holders.writers_waiting += 1;
        }
        loop {
            {
                let mut holders = self.holders.lock();
                let free = holders.writer.is_none() && holders.readers.iter().all(|&r| r == me);
                if free || (killable && dying()) {
                    holders.writers_waiting -= 1;
                    if !free {
                        return Err(FsError::Io);
                    }
                    holders.writer = Some((me, 1));
                    EXCLUSIVE[me].fetch_add(1, Ordering::Relaxed);
                    return Ok(());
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
            SHARED[me].fetch_sub(1, Ordering::Relaxed);
        }
    }

    fn release_exclusive(&self) {
        let mut holders = self.holders.lock();
        let Some((writer, depth)) = holders.writer.as_mut() else {
            return;
        };
        EXCLUSIVE[*writer].fetch_sub(1, Ordering::Relaxed);
        *depth -= 1;
        if *depth == 0 {
            holders.writer = None;
        }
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
    /// Hold `fs`'s names shared; `Ok(None)` when it has no names lock. A
    /// filesystem called with the table held needs it too: the walk takes
    /// the table per component and the call takes it again, so another
    /// task's rename can come in between whenever one of those takes parks.
    /// `Io` when it would wait while the task holds another instance's, or
    /// the task is killed while it waits (module docs).
    pub fn shared(fs: Arc<dyn Filesystem>) -> Result<Option<NamesGuard>, FsError> {
        let Some(names) = fs.names() else {
            return Ok(None);
        };
        names.shared()?;
        Ok(Some(NamesGuard {
            fs,
            exclusive: false,
        }))
    }

    /// Hold `fs`'s names exclusive; `Ok(None)` when it has no names lock.
    /// `Io` when the task holds another instance's exclusive, or would wait
    /// while it holds another's shared, or is killed while it waits (module
    /// docs).
    pub fn exclusive(fs: Arc<dyn Filesystem>) -> Result<Option<NamesGuard>, FsError> {
        Self::exclusive_as(fs, true)
    }

    /// [`NamesGuard::exclusive`] for cleanup that must not be given up
    /// (removing a closed unlinked file's hidden name): a task being killed
    /// waits on, as its holders end their calls. `Io` only when the task
    /// holds another instance's names.
    pub fn exclusive_to_end(fs: Arc<dyn Filesystem>) -> Result<Option<NamesGuard>, FsError> {
        Self::exclusive_as(fs, false)
    }

    fn exclusive_as(
        fs: Arc<dyn Filesystem>,
        killable: bool,
    ) -> Result<Option<NamesGuard>, FsError> {
        let Some(names) = fs.names() else {
            return Ok(None);
        };
        names.exclusive(killable)?;
        Ok(Some(NamesGuard {
            fs,
            exclusive: true,
        }))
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
