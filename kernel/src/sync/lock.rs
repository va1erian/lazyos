//! `sync::Lock<T>`: the kernel's interrupts-off lock for SMP-era state
//! (docs/smp-plan.md section 4.1; first users: the notification objects and
//! wait sets of issue #1047).
//!
//! A [`TicketLock`] around the data. Taking it turns interrupts off for as
//! long as the guard lives and puts the mask back when the guard drops, so
//! the lock can be taken from code that runs with interrupts on (the kernel
//! task, kernel threads) without an interrupt handler on the same CPU ever
//! finding it held. A CPU that takes a lock it already holds would spin for
//! ever; that is a kernel bug, and it panics at once instead, naming the
//! lock.
//!
//! Rules (docs/architecture/locking.md): never hold one across a park, a
//! poll point (`latency::window::poll_point`) or a wake (`notify_task`),
//! and take two only in their documented order.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};

use super::ticket::TicketLock;
use crate::arch::{cpu, irq};

/// How long (calibrated seconds) a waiter spins before it reports a lock
/// that will never be released.
const WATCHDOG_SECONDS: u64 = 10;

/// A value only one CPU at a time may touch, with interrupts off.
pub struct Lock<T> {
    ticket: TicketLock,
    name: &'static str,
    value: UnsafeCell<T>,
}

// SAFETY: the ticket lock gives one CPU at a time access to `value`, and the
// guard is the only way to reach it; `T: Send` is what moving access between
// CPUs needs.
unsafe impl<T: Send> Sync for Lock<T> {}
// SAFETY: as above; the lock owns its value.
unsafe impl<T: Send> Send for Lock<T> {}

impl<T> Lock<T> {
    /// A lock named `name` (the watchdog's and the recursion check's report).
    pub const fn new(name: &'static str, value: T) -> Lock<T> {
        Lock {
            ticket: TicketLock::new(),
            name,
            value: UnsafeCell::new(value),
        }
    }

    /// Take the lock, with interrupts off until the guard drops.
    #[track_caller]
    pub fn lock(&self) -> LockGuard<'_, T> {
        let saved = irq::save();
        let mine = cpu::id() + 1;
        if self.ticket.holder() == mine {
            panic!(
                "sync::Lock {}: taken again by the CPU holding it",
                self.name
            );
        }
        let bound = crate::arch::time::cycles_per_tick() * 100 * WATCHDOG_SECONDS;
        let name = self.name;
        self.ticket.lock(mine, bound, |holder| {
            panic!(
                "sync::Lock {name}: CPU{} waited {WATCHDOG_SECONDS} s, held by CPU{}",
                mine - 1,
                holder.saturating_sub(1)
            )
        });
        LockGuard {
            lock: self,
            saved: Some(saved),
        }
    }
}

/// Access to a [`Lock`]'s value; dropping it releases the lock and puts the
/// interrupt mask back.
pub struct LockGuard<'a, T> {
    lock: &'a Lock<T>,
    saved: Option<irq::Saved>,
}

impl<T> Deref for LockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the guard exists only while this CPU holds the lock.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for LockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as in `deref`, and `&mut self` makes the access unique.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for LockGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.ticket.unlock();
        if let Some(saved) = self.saved.take() {
            irq::restore(saved);
        }
    }
}
