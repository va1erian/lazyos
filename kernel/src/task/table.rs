//! The task table's lock.
//!
//! The timer's tick and the deadline timer's interrupt take it, so every
//! other holder must have interrupts off (the #382 rule): an interrupt that
//! stopped a holder on this CPU would spin on the lock forever. Which
//! holders broke the rule cannot be told from whether a run hung, only from
//! the lock itself, so test kernels check it here at every `lock`, whether
//! or not an interrupt came at that moment ([`audit`]). Other kernels take
//! the plain lock and find a broken rule only when an interrupt does
//! (`diag::interrupt_finds_table_held`).

use super::{TableLock, Task, MAX_TASKS};

pub(super) struct TaskTable(TableLock);

impl TaskTable {
    pub(super) const fn new() -> Self {
        Self(TableLock::new([const { None }; MAX_TASKS]))
    }

    /// Lock the table. Call with interrupts off.
    #[inline(always)]
    #[cfg_attr(lazyos_tests, track_caller)]
    pub(super) fn lock(&self) -> spin::MutexGuard<'_, [Option<Task>; MAX_TASKS]> {
        #[cfg(lazyos_tests)]
        audit::note();
        self.0.lock()
    }

    #[inline(always)]
    pub(super) fn try_lock(&self) -> Option<spin::MutexGuard<'_, [Option<Task>; MAX_TASKS]>> {
        self.0.try_lock()
    }

    #[inline(always)]
    pub(super) fn is_locked(&self) -> bool {
        self.0.is_locked()
    }
}

/// Test builds: who locked the table with interrupts on.
#[cfg(lazyos_tests)]
pub mod audit {
    use core::panic::Location;
    use core::ptr::null_mut;
    use core::sync::atomic::{AtomicPtr, Ordering};

    /// The first offender since [`take_unmasked`] (null: none).
    static UNMASKED: AtomicPtr<Location<'static>> = AtomicPtr::new(null_mut());

    #[track_caller]
    pub(super) fn note() {
        if crate::arch::irq::enabled() {
            let caller = core::ptr::from_ref(Location::caller()).cast_mut();
            let _ =
                UNMASKED.compare_exchange(null_mut(), caller, Ordering::Relaxed, Ordering::Relaxed);
        }
    }

    /// The first place that locked the table with interrupts on since the
    /// last call, if any did; forgets it.
    pub fn take_unmasked() -> Option<&'static Location<'static>> {
        let caller = UNMASKED.swap(null_mut(), Ordering::Relaxed);
        // SAFETY: null, or a `&'static Location` stored by `note`.
        unsafe { caller.as_ref() }
    }
}
