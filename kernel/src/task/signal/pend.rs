//! How many times a signal waits, and taking one of them.
//!
//! A bit in a pending set says that a signal waits, and the `siginfo` beside it
//! is the oldest one's. A standard signal (below [`SIGRTMIN`]) waits once: while
//! it does, the same one sent again is lost, as on Linux. A real-time signal
//! waits as often as it was sent, oldest first: the further ones are kept in
//! the process's list ([`Signals::further`]), at most [`QUEUED_MAX`] of them.

use super::stop::STOPS;
use super::*;

/// The first real-time signal (the kernel's `SIGRTMIN`; a C library keeps the
/// first two or three for itself).
pub const SIGRTMIN: u8 = 32;
/// Most real-time signals a process has waiting, besides the first of each.
/// POSIX asks for 32 (`_POSIX_SIGQUEUE_MAX`).
pub const QUEUED_MAX: usize = 512;

/// A real-time signal that waits behind an earlier one with its number.
pub(super) struct Further {
    /// The thread it was sent to ([`ThreadSig::generation`]: a slot's next
    /// thread does not get it), or `None` for the process.
    to: Option<u64>,
    sig: u8,
    info: SigInfo,
}

/// Let `sig` wait for the process, or for `thread` alone. Whether it does:
/// `false` when no more fit.
///
/// The kernel's own signals may be sent in interrupt context, where nothing may
/// be allocated, so they wait once (`may_grow` is false). So do a timer's, which
/// is only sent while its signal does not wait yet ([`timer_gate`]).
pub(super) fn put(
    state: &mut Signals,
    thread: Option<&mut ThreadSig>,
    sig: u8,
    info: SigInfo,
    may_grow: bool,
) -> bool {
    let to = thread.as_ref().map(|thread| thread.generation);
    state.stop_sent |= bit(sig) & STOPS != 0;
    let (pending, infos) = match thread {
        Some(thread) => (&mut thread.pending, &mut thread.infos),
        None => (&mut state.pending, &mut state.infos),
    };
    if *pending & bit(sig) == 0 {
        *pending |= bit(sig);
        infos[sig as usize] = info;
        return true;
    }
    if sig < SIGRTMIN || !may_grow {
        return true;
    }
    if state.further.len() >= QUEUED_MAX || state.further.try_reserve(1).is_err() {
        return false;
    }
    state.further.push(Further { to, sig, info });
    true
}

/// Take the oldest `sig`: the thread's own first, as Linux takes private
/// signals before shared ones. It waits for one of the two.
pub(super) fn take_one(state: &mut Signals, thread: &mut ThreadSig, sig: u8) -> SigInfo {
    let own = thread.pending & bit(sig) != 0;
    let to = own.then_some(thread.generation);
    let (pending, infos) = if own {
        (&mut thread.pending, &mut thread.infos)
    } else {
        (&mut state.pending, &mut state.infos)
    };
    take_first(&mut state.further, pending, infos, to, sig)
}

/// Take the oldest `sig` of one set; the next one, if any, takes its place.
fn take_first(
    further: &mut Vec<Further>,
    pending: &mut u64,
    infos: &mut [SigInfo; NSIG],
    to: Option<u64>,
    sig: u8,
) -> SigInfo {
    let next = further
        .iter()
        .position(|one| one.sig == sig && one.to == to);
    let info = infos[sig as usize];
    match next {
        Some(index) => infos[sig as usize] = further.remove(index).info,
        None => *pending &= !bit(sig),
    }
    info
}

/// Forget every `sig` that waits for the process or for `thread`: it is ignored.
pub(super) fn drop_all(state: &mut Signals, thread: &mut ThreadSig, sig: u8) {
    state.pending &= !bit(sig);
    thread.pending &= !bit(sig);
    let own = Some(thread.generation);
    state
        .further
        .retain(|one| one.sig != sig || (one.to.is_some() && one.to != own));
}

/// The thread in `slot` runs a new program, which replaced address space `old`
/// with `new`: what waits for the thread still does, and when it was `alone` in
/// `old`, so does what waits for the process and the thread blocks (as on Linux).
/// The timers' signals do not: the timers are gone. What the process ignores, the
/// program goes on ignoring (`nohup` relies on it); handlers are gone with the old
/// one.
pub fn exec_pending(slot: usize, old: AddressSpace, new: AddressSpace, alone: bool) {
    with_exec(slot, old, new, |from, to, thread| {
        for (old, new) in from.actions.iter().zip(&mut to.actions) {
            if *old == Disposition::Ignore {
                *new = Disposition::Ignore;
            }
        }
        drop_timers(&mut from.further, &mut thread.pending, &mut thread.infos, {
            Some(thread.generation)
        });
        if alone {
            drop_timers(&mut from.further, &mut from.pending, &mut from.infos, None);
        }
        let kept = if alone {
            from.pending & thread.blocked
        } else {
            0
        };
        let moves = |one: &mut Further| match one.to {
            Some(generation) => generation == thread.generation,
            None => kept & bit(one.sig) != 0,
        };
        // Without memory the further ones are lost, not the program.
        if to.further.try_reserve(from.further.len()).is_ok() {
            to.further.extend(from.further.extract_if(.., moves));
        }
        let mut rest = kept;
        while let Some(sig) = lowest_signal(rest) {
            rest &= !bit(sig);
            to.infos[sig as usize] = from.infos[sig as usize];
        }
        from.pending &= !kept;
        to.pending |= kept;
        to.stop_sent |= from.stop_sent;
    });
}

/// Forget the signals of POSIX timers in one set (`to` as in [`Further`]).
fn drop_timers(
    further: &mut Vec<Further>,
    pending: &mut u64,
    infos: &mut [SigInfo; NSIG],
    to: Option<u64>,
) {
    further.retain(|one| one.to != to || one.info.code != SI_TIMER);
    let mut rest = *pending;
    while let Some(sig) = lowest_signal(rest) {
        rest &= !bit(sig);
        if infos[sig as usize].code == SI_TIMER {
            take_first(further, pending, infos, to, sig);
        }
    }
}

/// Forget what was sent to threads that are gone: `live` are the generations of
/// the process's threads.
pub(super) fn drop_dead(state: &mut Signals, live: impl Fn(u64) -> bool) {
    state.further.retain(|one| one.to.is_none_or(&live));
}

/// How many wait behind the first of their number in `slot`'s process.
#[cfg(lazyos_tests)]
pub fn queued(slot: usize) -> usize {
    slot_info(slot).map_or(0, |(aspace, _)| {
        with_signals(aspace, |state| state.further.len())
    })
}
