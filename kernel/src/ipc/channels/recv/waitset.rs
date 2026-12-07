//! Waiting on several endpoints, and on the raw input bus, at once
//! (docs/performance-plan.md P1.3 and P1.4).
//!
//! `recv` parks on one endpoint, so a service with two sources of work (a
//! compositor with its request endpoint and its input-event endpoint;
//! `inputd` with its service endpoint and the raw input bus) had to sleep on
//! one with a short deadline and poll the other. [`wait_any`] parks once on
//! all of them and returns as soon as any is ready. It does not receive: the
//! caller then takes what it wants with `try_recv` (or drains the bus), so the
//! wait composes with every existing receive path and their rules
//! (transfers, poll grace, quota) stay where they are.
//!
//! The registration is the one `recv` makes: the task is added to each
//! endpoint's waiter list under the same lock that saw its inbox empty, and
//! to the raw bus's doorbell under the bus lock, then parks on the Messenger
//! wait queue. Any delivery, peer close or input publication wakes it through
//! that queue. All of this runs with interrupts off (syscall context) on one
//! CPU, so nothing can slip in between the checks and the park.
//!
//! A pending call is an item too ([`WAIT_ITEM_CALL`], `waitcall`, issue
//! #309): an event loop with requests in flight parks on their replies beside
//! its endpoints instead of blocking on the oldest call.
//!
//! Two flags widen the wait (P3 follow-ups). [`WAIT_DEADLINE_NS`] makes the
//! deadline absolute `arch::clock::monotonic_ns` instead of 100 Hz ticks, so
//! a 60 Hz frame or a client timer is not rounded to the tick. [`WAIT_FD`]
//! adds one of the caller's Linux descriptors (its number in the high half
//! of the flags) that counts as ready when `poll` would report `POLLIN` or a
//! hang-up: the desktop Terminal parks on its pty master beside its
//! compositor endpoints. Descriptor readiness has no per-object waiter list,
//! so a watching task is flagged in [`FD_WATCHERS`] and every `notify_poll`
//! (the advisory wake that pipes, ptys and sockets already ring for `poll`)
//! also wakes the flagged tasks parked here ([`wake_fd_watchers`]); the woken
//! wait rescans, exactly as `poll` does.

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::task::slotmask::SlotMask;

use super::*;

/// Most items (endpoints and pending calls) one wait may name.
pub const MAX_WAIT_ENDPOINTS: usize = 8;
/// Doorbell: the caller's raw input ring (syscall 25; `inputd`).
pub const WAIT_RAW_INPUT: u64 = 1;
/// Doorbell: a key event in the display input queue (the compositor).
pub const WAIT_DISPLAY_KEYS: u64 = 2;
/// Doorbell: an application acted on an `AF_INET` socket (the attached
/// `netd` only; `ipc::inet::bell`, docs/performance-plan.md P4.1).
pub const WAIT_INET: u64 = 4;
/// Doorbell: a child of the caller finished and waits to be reaped
/// (`task::childbell`, docs/performance-plan.md P7.1; any task).
pub const WAIT_CHILD: u64 = 8;
/// Doorbell: the Linux descriptor in bits 32..63 of the flags is readable
/// (or hung up).
pub const WAIT_FD: u64 = 16;
/// Doorbell: one of the caller's own calls ended and waits in its
/// completion queue (`completion.rs`, issue #725). The queue answers this
/// wait for every in-flight call at once, so an event loop composes its
/// calls with endpoints, timers and descriptors without naming each
/// transaction.
pub const WAIT_CALLS: u64 = 32;
/// Every doorbell [`wait_any`] knows.
pub const WAIT_DOORBELLS: u64 =
    WAIT_RAW_INPUT | WAIT_DISPLAY_KEYS | WAIT_INET | WAIT_CHILD | WAIT_FD | WAIT_CALLS;
/// Flag: the deadline is absolute monotonic nanoseconds, not PIT ticks.
pub const WAIT_DEADLINE_NS: u64 = 1 << 24;
/// Where [`WAIT_FD`]'s descriptor sits in the flags.
pub const WAIT_FD_SHIFT: u32 = 32;
/// Bit of the ready mask that means "the raw input bus has records".
pub const RAW_INPUT_READY: u64 = 1 << 63;
/// Bit of the ready mask that means "the display input queue has events".
pub const DISPLAY_INPUT_READY: u64 = 1 << 62;
/// Bit of the ready mask that means "the `AF_INET` pump has work".
pub const INET_READY: u64 = 1 << 61;
/// Bit of the ready mask that means "a child waits to be reaped".
pub const CHILD_READY: u64 = 1 << 60;
/// Bit of the ready mask that means "the [`WAIT_FD`] descriptor is readable".
pub const FD_READY: u64 = 1 << 59;
/// Bit of the ready mask that means "the caller's completion queue holds a
/// finished call".
pub const CALLS_READY: u64 = 1 << 58;

/// Tasks parked in [`wait_any`] on a descriptor ([`WAIT_FD`]): a bitmap, so
/// a wake walks the watchers, not every task slot.
static FD_WATCHERS: SlotMask = SlotMask::new();
/// How many [`FD_WATCHERS`] are set, so a `notify_poll` with nobody watching
/// (the common case) costs one load.
static FD_WATCHING: AtomicUsize = AtomicUsize::new(0);

/// Flag or unflag `slot` as watching a descriptor, keeping the count.
fn watch_fd(slot: usize, on: bool) {
    if FD_WATCHERS.assign(slot, on) {
        if on {
            FD_WATCHING.fetch_add(1, Ordering::Relaxed);
        } else {
            FD_WATCHING.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// How many tasks are parked on a descriptor (test hook: a leak shows up as
/// a count that never returns to zero).
#[allow(dead_code)]
pub fn fd_watchers() -> usize {
    FD_WATCHING.load(Ordering::Relaxed)
}

/// Flag or unflag `slot` as a descriptor watcher without a wait (the suite's
/// drive of the mask and its count).
#[cfg(lazyos_tests)]
pub fn set_fd_watcher(slot: usize, on: bool) {
    watch_fd(slot, on);
}

/// The slots flagged as descriptor watchers, ascending (tests).
#[cfg(lazyos_tests)]
pub fn fd_watcher_slots() -> alloc::vec::Vec<usize> {
    FD_WATCHERS.snapshot().iter().collect()
}

/// Forget a dead task's descriptor watch (task teardown): its wait loop never
/// ran to clear the flag, and the slot may be reused.
pub fn forget_fd_watcher(slot: usize) {
    watch_fd(slot, false);
}

/// Whether `flags` uses only what [`wait_any`] knows: doorbells, the
/// nanosecond flag, and a descriptor number with [`WAIT_FD`] (the syscall
/// gate refuses anything else before the op runs).
pub fn wait_flags_known(flags: u64) -> bool {
    let low = flags & ((1 << WAIT_FD_SHIFT) - 1);
    let fd = flags >> WAIT_FD_SHIFT;
    low & !(WAIT_DOORBELLS | WAIT_DEADLINE_NS) == 0 && (fd == 0 || low & WAIT_FD != 0)
}

/// Park until one of `handles` is ready, or until one of the doorbells in
/// `flags` ([`WAIT_RAW_INPUT`], [`WAIT_DISPLAY_KEYS`], [`WAIT_INET`],
/// [`WAIT_FD`]) rings, or until `deadline` passes (absolute ticks, or
/// monotonic nanoseconds with [`WAIT_DEADLINE_NS`]). A word of `handles` is
/// an endpoint, ready when it has a message (or its peer closed), or, with
/// [`WAIT_ITEM_CALL`], a call the caller began and has not awaited, ready
/// when its transaction ended (`waitcall`). Returns the ready mask: bit `i`
/// for `handles[i]`, [`RAW_INPUT_READY`], [`DISPLAY_INPUT_READY`],
/// [`INET_READY`] and [`FD_READY`] for the doorbells.
///
/// A pending call's own deadline bounds the park: when it passes, the call
/// is expired (as `await_reply` would) and reported ready, so the caller's
/// await returns `TimedOut`; the wait itself times out only at `deadline`.
///
/// Errors: `BadParcel` for an empty or oversized set, an unknown flag, or a
/// descriptor number without [`WAIT_FD`]; the handle errors of `recv` for a
/// bad handle; `NoTransaction` / `NotCaller` for a call that does not exist
/// or is not the caller's; `WrongKind` for a doorbell the caller may not ring
/// (no raw ring; not the display owner; no such descriptor), `TimedOut`, and
/// `Canceled` when a fatal signal must end the task.
pub fn wait_any(handles: &[u64], flags: u64, deadline: Option<u64>) -> Result<u64, Error> {
    let fd = flags >> WAIT_FD_SHIFT;
    let low = flags & ((1 << WAIT_FD_SHIFT) - 1);
    let in_ns = low & WAIT_DEADLINE_NS != 0;
    let doorbells = low & !WAIT_DEADLINE_NS;
    let empty = handles.is_empty() && doorbells == 0;
    let stray_fd = fd != 0 && doorbells & WAIT_FD == 0;
    if handles.len() > MAX_WAIT_ENDPOINTS || empty || doorbells & !WAIT_DOORBELLS != 0 || stray_fd {
        return Err(Error::BadParcel);
    }
    // `fd` came from 32 bits, so it fits a `usize` on this 64-bit kernel.
    let fd = (doorbells & WAIT_FD != 0).then_some(fd as usize);
    let me = task::current();
    let mut items = [Item::NONE; MAX_WAIT_ENDPOINTS];
    for (item, &word) in items.iter_mut().zip(handles) {
        *item = resolve_item(word, me)?;
    }
    let items = &items[..handles.len()];
    // A `WAIT_CALLS` waiter's own pending calls bound the park too (and
    // their ends are the doorbell's content), even though the set does not
    // name them.
    let calls_bound = (doorbells & WAIT_CALLS != 0)
        .then(|| completion::caller_deadline(me))
        .flatten();
    // Everything below parks in nanoseconds; the caller's deadline is ticks
    // unless it asked otherwise.
    let deadline_ns = deadline.map(|d| if in_ns { d } else { task::ticks_to_ns(d) });
    loop {
        let (mut ready, call_deadline) = ready_or_register(items, me);
        if doorbells & WAIT_CALLS != 0 && completion::ready(me) {
            // Nothing to arm (the queue is level; `record` rings a parked
            // task directly): just its ready bit.
            ready |= CALLS_READY;
        }
        let call_deadline = earlier(call_deadline, calls_bound);
        match arm_doorbells(doorbells, fd, me) {
            Ok(rung) => ready |= rung,
            Err(error) => {
                unregister(items, me, doorbells);
                return Err(error);
            }
        }
        if ready != 0 {
            unregister(items, me, doorbells);
            return Ok(ready);
        }
        let park_until = earlier(deadline_ns, call_deadline.map(task::ticks_to_ns));
        let reason = MESSENGER.wait_ns(me, park_until);
        unregister(items, me, doorbells);
        if reason == WakeReason::TimedOut {
            // A due call is expired here and reported by the rescan; only
            // the caller's own deadline ends the wait with `TimedOut`.
            // With no call deadline in play the park ended on the caller's
            // deadline, exactly as before calls could be waited on.
            if call_deadline.is_none() {
                return Err(Error::TimedOut);
            }
            expire_due_calls(items);
            // The doorbell's calls too: parked on `WAIT_CALLS`, none of
            // them was named.
            if doorbells & WAIT_CALLS != 0 {
                completion::expire_due(me);
            }
            let due = deadline_ns.is_some_and(|d| d <= crate::arch::clock::monotonic_ns());
            if due && !any_call_ready(items) {
                return Err(Error::TimedOut);
            }
        }
        // As in `recv`: a fatal signal, a kill, and for a Linux task any
        // deliverable signal must reach the syscall return (`-ECANCELED`,
        // the caller waits again after its handler). Parking again kept an
        // idle client's `SIGTERM`, and the `SIGKILL` after it, until the
        // wait's own deadline.
        if reason == WakeReason::Interrupted && task::signal::wait_interrupted(me) {
            return Err(Error::Canceled);
        }
    }
}

/// The ready mask of `items` and the earliest deadline (ticks) of their
/// pending calls; `me` is registered on every endpoint that is not ready,
/// under the one lock that saw it empty. A vanished channel counts as ready,
/// so the caller's receive reports what happened to it; a call needs no
/// registration (its caller is woken by every terminal transition).
fn ready_or_register(items: &[Item], me: usize) -> (u64, Option<u64>) {
    let mut channels = CHANNELS.lock();
    let mut ready = 0;
    let mut call_deadline = None;
    for (index, item) in items.iter().enumerate() {
        match *item {
            Item::Endpoint(id, side) => match find_channel(&mut channels, id) {
                Ok(channel) => {
                    let inbox_ready = !channel.endpoints[side].inbox.is_empty();
                    if inbox_ready || channel.endpoints[1 - side].closed {
                        ready |= 1 << index;
                    } else {
                        add_waiter(&mut channel.endpoints[side], me);
                    }
                }
                Err(_) => ready |= 1 << index,
            },
            Item::Call(txn_id) => match call_state(&mut channels, txn_id) {
                Ok(()) => ready |= 1 << index,
                Err(deadline) => call_deadline = earlier(call_deadline, deadline),
            },
        }
    }
    (ready, call_deadline)
}

/// Whether any call of `items` has ended (after a timed-out park expired the
/// due ones).
fn any_call_ready(items: &[Item]) -> bool {
    let mut channels = CHANNELS.lock();
    items.iter().any(|item| match *item {
        Item::Call(txn_id) => call_state(&mut channels, txn_id).is_ok(),
        Item::Endpoint(..) => false,
    })
}

/// Arm each requested doorbell; the ready bits of those already ringing
/// (nothing is armed for them).
fn arm_doorbells(doorbells: u64, fd: Option<usize>, me: usize) -> Result<u64, Error> {
    let mut ready = 0;
    if let Some(fd) = fd {
        // Flag first, then look: a `notify_poll` between the two finds the
        // flag; one before it is covered by the look itself.
        watch_fd(me, true);
        let interesting = crate::ipc::pipe::POLLIN;
        match task::fd_poll(fd, interesting) {
            Some(0) => {}
            Some(_) => ready |= FD_READY,
            None => return Err(Error::WrongKind),
        }
    }
    if doorbells & WAIT_RAW_INPUT != 0 {
        match crate::input::bus::arm_doorbell(me) {
            Ok(true) => ready |= RAW_INPUT_READY,
            Ok(false) => {}
            Err(_) => return Err(Error::WrongKind),
        }
    }
    if doorbells & WAIT_DISPLAY_KEYS != 0 {
        match crate::display::arm_key_doorbell(me) {
            Ok(true) => ready |= DISPLAY_INPUT_READY,
            Ok(false) => {}
            Err(()) => return Err(Error::WrongKind),
        }
    }
    if doorbells & WAIT_INET != 0 {
        match crate::ipc::inet::bell::arm(me) {
            Ok(true) => ready |= INET_READY,
            Ok(false) => {}
            Err(()) => return Err(Error::WrongKind),
        }
    }
    if doorbells & WAIT_CHILD != 0 && crate::task::childbell::arm(me) {
        ready |= CHILD_READY;
    }
    if doorbells & WAIT_CALLS != 0 && super::completion::ready(me) {
        // Nothing to arm: the queue is level, and its `record` ring wakes a
        // parked task directly.
        ready |= CALLS_READY;
    }
    Ok(ready)
}

/// Drop every registration [`ready_or_register`] and the doorbells made.
fn unregister(items: &[Item], me: usize, doorbells: u64) {
    for item in items {
        if let Item::Endpoint(id, side) = *item {
            remove_waiter(id, side, me);
        }
    }
    if doorbells & WAIT_RAW_INPUT != 0 {
        crate::input::bus::disarm_doorbell(me);
    }
    if doorbells & WAIT_DISPLAY_KEYS != 0 {
        crate::display::disarm_key_doorbell(me);
    }
    if doorbells & WAIT_INET != 0 {
        crate::ipc::inet::bell::disarm(me);
    }
    if doorbells & WAIT_CHILD != 0 {
        crate::task::childbell::disarm(me);
    }
    if doorbells & WAIT_FD != 0 {
        watch_fd(me, false);
    }
}

/// Wake every task parked in [`wait_any`] on a descriptor: called by
/// `task::notify_poll`, so anything that can make a descriptor readable
/// (pipe and pty writes, hang-ups, socket data) reaches it as it reaches
/// `poll`. Advisory, like that queue: the woken wait rescans and parks again
/// if its descriptor is still not ready.
pub fn wake_fd_watchers() {
    if FD_WATCHING.load(Ordering::Relaxed) == 0 {
        return;
    }
    for slot in FD_WATCHERS.snapshot().iter() {
        MESSENGER.notify_task(slot);
    }
}

/// Wake `slot` if it is parked on the Messenger queue (the raw bus's
/// doorbell). Takes the queue and task-table locks: call with no bus lock
/// held.
pub fn wake_parked(slot: usize) {
    MESSENGER.notify_task(slot);
}
