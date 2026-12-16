//! The kernel's doorbells in a wait set (issue #1047;
//! docs/architecture/event-rings-and-wait-sets.md): the raw input bus, the
//! display key queue, the `AF_INET` pump, child exits and descriptors wake a
//! task parked beside its endpoints (docs/performance-plan.md P1.3, P1.4,
//! P4.1, P7.1).
//!
//! A Realtime kernel thread parks in `waitset::wait::wait` on a set the
//! kernel task fills by object id: endpoints whose receiving handles the
//! kernel task keeps (it drains them itself), the thread's own doorbells,
//! the thread's descriptors. Every wake is a real publication, key, socket
//! request, exit, write or timeout followed by a real context switch.

use core::sync::atomic::{AtomicU64, Ordering};

use super::waitset_obj_suite::counts;
use super::*;
use crate::input::bus;
use crate::ipc::channels::{self, harness as chan};
use crate::ipc::notify;
use crate::ipc::waitset::kernel::{self as doorbells, Kind};
use crate::ipc::waitset::wait::{self, WaitError};
use crate::ipc::waitset::{self, Source, READABLE};
use crate::task::wait::WaitQueue;
use crate::task::{PriorityClass, WaitKind};

/// Item tokens: endpoint `i` is token `i`; the doorbells and a descriptor
/// sit at the top, so a wait's mask has one bit per item.
pub(super) const RAW_INPUT: u64 = 63;
pub(super) const DISPLAY_KEYS: u64 = 62;
pub(super) const INET: u64 = 61;
pub(super) const CHILD: u64 = 60;
pub(super) const FD: u64 = 59;

/// The set the thread waits on (an object id) and its deadline (absolute
/// monotonic ns; 0: none).
static SET: AtomicU64 = AtomicU64::new(0);
pub(super) static DEADLINE: AtomicU64 = AtomicU64::new(0);
/// What the last wait returned: bit `token` per ready item, or a code below;
/// and the events of its ready items, ORed.
pub(super) static LAST: AtomicU64 = AtomicU64::new(0);
pub(super) static EVENTS: AtomicU64 = AtomicU64::new(0);
pub(super) static WAITS: AtomicU64 = AtomicU64::new(0);
/// `monotonic_ns` when the last wait returned, read in the thread itself.
pub(super) static RETURNED_NS: AtomicU64 = AtomicU64::new(0);
/// The thread parks here between rounds.
pub(super) static GATE: WaitQueue = WaitQueue::new(WaitKind::Sleep);
pub(super) const TIMED_OUT: u64 = u64::MAX;
const FAILED: u64 = u64::MAX - 1;

pub(super) fn parcel_bytes() -> Result<Vec<u8>, String> {
    let mut body = libmessenger::Encoder::new();
    body.u32(1, 7).map_err(|e| e.message())?;
    let parcel = libmessenger::Parcel {
        header: libmessenger::Header {
            version: libmessenger::VERSION,
            flags: libmessenger::flags::ONE_WAY,
            interface_id: 0x77,
            method: 1,
            txn_id: 0,
            reply_to: 0,
            deadline_ns: 0,
        },
        body: body.finish(),
        objects: Vec::new(),
    };
    let mut bytes = Vec::new();
    parcel.encode(&mut bytes).map_err(|e| e.message())?;
    Ok(bytes)
}

/// The waiting thread: one wait per round, its outcome in `LAST`/`EVENTS`.
extern "C" fn waiter() -> ! {
    let me = task::current();
    loop {
        GATE.wait(me, None);
        let deadline = match DEADLINE.load(Ordering::Relaxed) {
            0 => None,
            ns => Some(ns),
        };
        let (outcome, events) = match wait::wait(SET.load(Ordering::Relaxed), 64, deadline) {
            Ok(ready) => ready.iter().fold((0, 0), |(mask, events), r| {
                (mask | 1u64 << (r.token % 64), events | u64::from(r.events))
            }),
            Err(WaitError::TimedOut) => (TIMED_OUT, 0),
            Err(_) => (FAILED, 0),
        };
        RETURNED_NS.store(crate::arch::time::monotonic_ns(), Ordering::Relaxed);
        EVENTS.store(events, Ordering::Relaxed);
        LAST.store(outcome, Ordering::Relaxed);
        WAITS.fetch_add(1, Ordering::Relaxed);
    }
}

pub(super) struct Rig {
    pub(super) thread: usize,
    set: u64,
    /// The kernel task's sending and receiving handles, per endpoint item.
    pub(super) senders: Vec<u64>,
    receivers: Vec<u64>,
    /// Doorbell objects whose wait end the rig holds.
    bells: Vec<u64>,
    before: (usize, usize, usize),
}

/// A Realtime waiting thread parked at its gate, with a set holding
/// `endpoints` endpoint items.
pub(super) fn rig(endpoints: usize) -> Result<Rig, String> {
    task::register_kernel();
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    task::set_blocked(false);
    channels::reset();
    bus::reset();
    let before = counts();
    let thread = task::kthread::spawn_kernel_thread("waitset", waiter, PriorityClass::Realtime)
        .map_err(|e| format!("spawn: {e}"))?;
    // A Realtime thread runs to its first park at the first yield.
    task::switch::yield_now();
    check!(GATE.contains(thread), "the thread did not park at its gate");
    let set = waitset::create().map_err(|e| format!("set: {e:?}"))?;
    SET.store(set, Ordering::Relaxed);
    DEADLINE.store(0, Ordering::Relaxed);
    WAITS.store(0, Ordering::Relaxed);
    let mut rig = Rig {
        thread,
        set,
        senders: Vec::new(),
        receivers: Vec::new(),
        bells: Vec::new(),
        before,
    };
    for _ in 0..endpoints {
        rig.add_endpoint()?;
    }
    Ok(rig)
}

impl Rig {
    /// One more endpoint item, its token the next index.
    pub(super) fn add_endpoint(&mut self) -> Result<(), String> {
        let (sender, receiver) = channels::create().map_err(|e| format!("{e:?}"))?;
        let entry = crate::ipc::handles::get(receiver).map_err(|e| format!("{e:?}"))?;
        let token = self.receivers.len() as u64;
        self.add(token, Source::Endpoint(entry.object_id))?;
        self.senders.push(sender);
        self.receivers.push(receiver);
        Ok(())
    }

    pub(super) fn add(&self, token: u64, source: Source) -> Result<(), String> {
        waitset::add(self.set, token, source, READABLE).map_err(|e| format!("add {token}: {e:?}"))
    }

    /// Open the thread's `kind` doorbell as item `token`, its open's own
    /// signal taken (so a wait parks until the source rings); the rig
    /// releases its wait end at teardown.
    pub(super) fn bell(&mut self, kind: Kind, token: u64) -> Result<u64, String> {
        let id = self.open_bell(kind, token)?;
        self.bells.push(id);
        Ok(id)
    }

    /// [`Rig::bell`] without the rig's release: the caller gives it back with
    /// [`Rig::drop_bell`].
    pub(super) fn open_bell(&self, kind: Kind, token: u64) -> Result<u64, String> {
        let id = doorbells::open(kind, self.thread).map_err(|e| format!("{kind:?}: {e:?}"))?;
        let _ = notify::take(id);
        self.add(token, Source::Notify(id))?;
        Ok(id)
    }

    /// Remove item `token` and release the wait end of doorbell `id`.
    pub(super) fn drop_bell(&self, token: u64, id: u64) -> Result<(), String> {
        waitset::remove(self.set, token).map_err(|e| format!("remove {token}: {e:?}"))?;
        waitset::mark_all(notify::release(id, true));
        Ok(())
    }

    /// Take the message the thread was woken for, on endpoint `index`.
    pub(super) fn take(&self, index: usize) -> bool {
        matches!(channels::try_recv(self.receivers[index]), Ok(Some(_)))
    }

    /// Start one wait: the thread runs (it outranks the kernel task) until
    /// it parks in its set.
    pub(super) fn start_wait(&self) -> Result<(), String> {
        GATE.notify_one();
        task::preempt_point();
        check!(
            !GATE.contains(self.thread),
            "the thread did not leave its gate"
        );
        Ok(())
    }

    /// The result of the wait that just finished (the thread is back at its
    /// gate). Wakes are delivered through a preemption point, as a syscall
    /// return would.
    pub(super) fn finish_wait(&self, waits_before: u64) -> Result<u64, String> {
        task::preempt_point();
        check!(
            WAITS.load(Ordering::Relaxed) == waits_before + 1,
            "the wait did not return (waits {} -> {})",
            waits_before,
            WAITS.load(Ordering::Relaxed)
        );
        check!(
            GATE.contains(self.thread),
            "the thread is not back at its gate"
        );
        Ok(LAST.load(Ordering::Relaxed))
    }

    /// Start a wait that must park: nothing in the set is ready.
    pub(super) fn park(&self, label: &str) -> Result<u64, String> {
        let before = WAITS.load(Ordering::Relaxed);
        self.start_wait()?;
        check!(
            WAITS.load(Ordering::Relaxed) == before,
            "{label}: the wait returned {:#x} at once",
            LAST.load(Ordering::Relaxed)
        );
        Ok(before)
    }

    /// Let the thread run one wait that must return at once (its set holds
    /// a ready item); what it returned.
    pub(super) fn wait_ready(&self) -> Result<u64, String> {
        let before = WAITS.load(Ordering::Relaxed);
        GATE.notify_one();
        task::preempt_point();
        check!(
            WAITS.load(Ordering::Relaxed) == before + 1,
            "a ready set did not satisfy the wait at once"
        );
        Ok(LAST.load(Ordering::Relaxed))
    }

    /// Close the set, end the thread, give back every doorbell; no set,
    /// watcher, notification or endpoint registration may be left.
    pub(super) fn teardown(self) -> Result<(), String> {
        task::harness::switch_current(task::KERNEL_TASK);
        waitset::close(self.set);
        channels::forget_task(self.thread);
        task::harness::finish(self.thread, 0);
        GATE.notify_all();
        while task::reap_child().is_some() {}
        doorbells::teardown_task(self.thread);
        for id in self.bells {
            waitset::mark_all(notify::release(id, true));
        }
        let left = chan::total_waiters();
        channels::reset();
        bus::reset();
        task::harness::reset();
        check!(left == 0, "{left} endpoint registrations leaked");
        let (before, after) = (self.before, counts());
        check!(after == before, "leaked: {before:?} -> {after:?}");
        Ok(())
    }
}

/// The raw input doorbell: a publication wakes a consumer parked on its
/// bell (alone, and beside an endpoint), the records are there to drain,
/// one published while nobody waits is kept for the next wait, and only a
/// task holding a raw ring may open it.
pub fn raw_input_doorbell() -> Result<(), String> {
    let mut rig = rig(0)?;
    let slot = bus::open(rig.thread).map_err(|e| format!("{e:?}"))?;
    check!(
        doorbells::open(Kind::RawInput, task::KERNEL_TASK).is_err(),
        "a task without a ring opened the raw input doorbell"
    );
    let bell = rig.bell(Kind::RawInput, RAW_INPUT)?;
    let mut out = Vec::new();
    for label in ["bell only", "bell and an endpoint"] {
        if label != "bell only" {
            rig.add_endpoint()?;
        }
        let before = rig.park(label)?;
        bus::publish(bus::device::PS2_KEYBOARD, bus::kind::KEY, 30, 1);
        let mask = rig.finish_wait(before)?;
        check!(mask == 1 << RAW_INPUT, "{label}: mask {mask:#x}");
        let _ = notify::take(bell);
        out.clear();
        bus::drain(slot, rig.thread, 16, &mut out).map_err(|e| format!("{e:?}"))?;
        check!(out.len() == 1, "{label}: {} records to drain", out.len());
    }
    // A record published while the thread is not parked: the word stays
    // set, so the next wait returns at once.
    bus::publish(bus::device::PS2_KEYBOARD, bus::kind::KEY, 30, 0);
    let mask = rig.wait_ready()?;
    check!(mask == 1 << RAW_INPUT, "a waiting record gave {mask:#x}");
    let _ = notify::take(bell);
    rig.teardown()
}

/// The display key doorbell: a key pushed into the display input queue
/// wakes the owner parked on it; a pointer event does not (the compositor
/// takes the pointer from `inputd`); only the owner may open it.
pub fn display_key_doorbell() -> Result<(), String> {
    use crate::input::keyboard::Key;
    let mut rig = rig(1)?;
    crate::display::reset();
    crate::display::set_owner_for_test(rig.thread);
    check!(
        doorbells::open(Kind::DisplayKeys, task::KERNEL_TASK).is_err(),
        "a task that does not own the display opened its key doorbell"
    );
    let bell = rig.bell(Kind::DisplayKeys, DISPLAY_KEYS)?;
    let before = rig.park("key")?;
    crate::display::push_key(Key::Char('a'), true);
    let mask = rig.finish_wait(before)?;
    check!(mask == 1 << DISPLAY_KEYS, "a key gave mask {mask:#x}");
    let _ = notify::take(bell);

    let before = rig.park("pointer")?;
    crate::display::push_pointer_move(3, 4);
    task::preempt_point();
    check!(
        WAITS.load(Ordering::Relaxed) == before,
        "a pointer move rang the key doorbell"
    );
    channels::send(rig.senders[0], &parcel_bytes()?).map_err(|e| format!("{e:?}"))?;
    let mask = rig.finish_wait(before)?;
    check!(mask == 1, "the endpoint did not wake the owner: {mask:#x}");
    check!(rig.take(0), "the message was not there to take");
    crate::display::reset();
    rig.teardown()
}

/// Soak: 100 000 rounds of a send to a pseudo-random one of eight
/// endpoints, interleaved with bus publications, each waking the parked
/// thread with exactly that item; no registration, queue entry, watcher or
/// object leaks.
pub fn doorbell_soak() -> Result<(), String> {
    const ROUNDS: u64 = 100_000;
    const ENDPOINTS: usize = 8;
    let mut rig = rig(ENDPOINTS)?;
    let slot = bus::open(rig.thread).map_err(|e| format!("{e:?}"))?;
    let bell = rig.bell(Kind::RawInput, RAW_INPUT)?;
    let message = parcel_bytes()?;
    let mut drained = Vec::new();
    for round in 0..ROUNDS {
        let before = WAITS.load(Ordering::Relaxed);
        rig.start_wait()?;
        let pick = ((round * 2_654_435_761) >> 7) as usize % (ENDPOINTS + 1);
        let expected = if pick == ENDPOINTS {
            let value = (round & 1) as i32;
            bus::publish(bus::device::PS2_MOUSE, bus::kind::BUTTON, 1, value);
            1 << RAW_INPUT
        } else {
            channels::send(rig.senders[pick], &message).map_err(|e| format!("{e:?}"))?;
            1 << pick
        };
        let mask = rig.finish_wait(before)?;
        check!(
            mask == expected,
            "round {round}: mask {mask:#x}, expected {expected:#x}"
        );
        if pick == ENDPOINTS {
            let _ = notify::take(bell);
            drained.clear();
            bus::drain(slot, rig.thread, 16, &mut drained).map_err(|e| format!("{e:?}"))?;
        } else {
            check!(rig.take(pick), "round {round}: nothing to take");
        }
        check!(
            chan::total_waiters() == 0 && chan::queued_waiters() == 0,
            "round {round}: {} registrations, {} queue entries",
            chan::total_waiters(),
            chan::queued_waiters()
        );
    }
    crate::trace::test!("ipc_waitset_soak:INFO:rounds={ROUNDS} endpoints={ENDPOINTS}");
    rig.teardown()
}

#[path = "waitset_child.rs"]
mod child;
#[path = "waitset_inet.rs"]
mod inet;

pub(super) const CASES: &[(&str, Test)] = &[
    ("ipc_waitset_raw_input_doorbell", raw_input_doorbell),
    ("ipc_waitset_display_key_doorbell", display_key_doorbell),
    ("ipc_waitset_inet_doorbell", inet::inet_doorbell),
    ("ipc_waitset_inet_takeover", inet::inet_takeover),
    ("ipc_waitset_inet_takeover_soak", inet::inet_takeover_soak),
    ("ipc_waitset_inet_dead_netd", inet::inet_dead_netd),
    ("ipc_waitset_soak", doorbell_soak),
    ("ipc_waitset_child_doorbell", child::child_doorbell),
    ("ipc_waitset_child_soak", child::child_soak),
];
