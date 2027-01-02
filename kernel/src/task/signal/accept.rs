//! Taking a signal instead of having it delivered: `sigwaitinfo` and
//! `sigtimedwait`, and `Take` of `os.lazy.signal.v1`.
//!
//! The caller normally holds back (blocks) what it waits for, and so do its
//! other threads. While it waits, the signals it named wake it although they
//! are blocked ([`ThreadSig::waiting`]), and one that its process ignores is
//! kept for it.

use super::*;
use crate::arch::time::monotonic_ns;

/// Why a wait for a signal ended without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoSignal {
    /// None came in time.
    TimedOut,
    /// Another signal is to be delivered, or the process ends.
    Interrupted,
}

/// Take one signal of `set` that waits for thread `slot`: the lowest of its own,
/// else the lowest of its process.
pub fn take(slot: usize, set: u64) -> Option<(u8, SigInfo)> {
    let (aspace, _) = slot_info(slot)?;
    let set = clean_mask(set);
    with_both(aspace, slot, |state, thread| {
        let sig =
            lowest_signal(thread.pending & set).or_else(|| lowest_signal(state.pending & set))?;
        Some((sig, take_one(state, thread, sig)))
    })
}

/// Take one signal of `set`, waiting for it until `deadline`
/// (`arch::time::monotonic_ns`; `None`: as long as it takes). A deadline that is
/// over only looks.
///
/// Called with interrupts off, so nothing is sent between the look and the
/// park.
pub fn wait_for(set: u64, deadline: Option<u64>) -> Result<(u8, SigInfo), NoSignal> {
    let slot = current();
    with_thread(slot, |thread| {
        thread.waiting = clean_mask(set);
        thread.handed = None;
    });
    let taken = loop {
        if let Some(handed) = with_thread(slot, |thread| thread.handed.take()) {
            break Ok(handed);
        }
        if killed(slot) {
            break Err(NoSignal::Interrupted);
        }
        if let Some(taken) = take(slot, set) {
            break Ok(taken);
        }
        if deadline.is_some_and(|end| monotonic_ns() >= end) {
            break Err(NoSignal::TimedOut);
        }
        if wait_interrupted(slot) {
            break Err(NoSignal::Interrupted);
        }
        crate::task::wait::SLEEP.wait_ns(slot, deadline);
    };
    with_thread(slot, |thread| thread.waiting = 0);
    taken
}
