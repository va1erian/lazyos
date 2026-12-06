//! The test suite's stand-ins for time and for a daemon task: with a server
//! installed, a waiting requester calls it instead of parking, and the
//! clock can be moved forward to reach a deadline. Outside the test build
//! the clock never moves and there is no server.

#[cfg(lazyos_tests)]
mod fake {
    use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use fused::wire::Request;
    use spin::Mutex;

    use super::super::{Phase, Stats, MAX_PROVIDERS, SLICE_TICKS, SLOTS};

    static OFFSET: AtomicU64 = AtomicU64::new(0);
    static PARKLESS: AtomicBool = AtomicBool::new(false);
    static PARKS: AtomicU64 = AtomicU64::new(0);
    static SERVER: Mutex<Option<fn(usize)>> = Mutex::new(None);
    /// Tasks (plus one; 0 is a free entry) that act as if a fatal signal
    /// were pending. Atomics, not a lock: asked under a slot's lock.
    static DOOMED: [AtomicUsize; 16] = [const { AtomicUsize::new(0) }; 16];
    /// Per slot, the last ticket that took it, and the queue's counters.
    static TAKEN: [AtomicU64; MAX_PROVIDERS] = [const { AtomicU64::new(0) }; MAX_PROVIDERS];
    static OUT_OF_ORDER: AtomicU64 = AtomicU64::new(0);
    static LEFT_FRONT: AtomicU64 = AtomicU64::new(0);
    static LEFT_BEHIND: AtomicU64 = AtomicU64::new(0);
    /// Which task took each recent ticket (task plus one), by ticket modulo
    /// the ring's length.
    static TICKET_AT: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
    static TASK_AT: [AtomicUsize; 64] = [const { AtomicUsize::new(0) }; 64];

    /// Make the current task act (or stop acting) as if a fatal signal were
    /// pending.
    pub fn set_doomed(on: bool) {
        let me = crate::task::current();
        if on {
            doom(me);
            return;
        }
        for entry in &DOOMED {
            let _ = entry.compare_exchange(me + 1, 0, Ordering::AcqRel, Ordering::Relaxed);
        }
    }

    /// Make `task` act as if a fatal signal were pending.
    pub fn doom(task: usize) {
        if DOOMED
            .iter()
            .any(|entry| entry.load(Ordering::Acquire) == task + 1)
        {
            return;
        }
        for entry in &DOOMED {
            let free = entry.compare_exchange(0, task + 1, Ordering::AcqRel, Ordering::Relaxed);
            if free.is_ok() {
                return;
            }
        }
    }

    /// Doom nobody.
    pub fn undoom_all() {
        for entry in &DOOMED {
            entry.store(0, Ordering::Release);
        }
    }

    /// Whether the current task was doomed.
    pub fn doomed() -> bool {
        let me = crate::task::current() + 1;
        DOOMED
            .iter()
            .any(|entry| entry.load(Ordering::Acquire) == me)
    }

    /// Ticket `ticket` took slot `index`: tickets take it in order.
    pub fn took(index: usize, ticket: u64) {
        if ticket <= TAKEN[index].swap(ticket, Ordering::Relaxed) {
            OUT_OF_ORDER.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// The current task took ticket `ticket`.
    pub fn ticket_taken(ticket: u64) {
        let at = (ticket % TICKET_AT.len() as u64) as usize;
        TASK_AT[at].store(crate::task::current() + 1, Ordering::Release);
        TICKET_AT[at].store(ticket, Ordering::Release);
    }

    /// The task waiting at position `at` of slot `index`'s queue.
    pub fn waiter_task(index: usize, at: usize) -> Option<usize> {
        let ticket = *SLOTS[index].state.lock().waiters.get(at)?;
        let entry = (ticket % TICKET_AT.len() as u64) as usize;
        if TICKET_AT[entry].load(Ordering::Acquire) != ticket {
            return None;
        }
        TASK_AT[entry].load(Ordering::Acquire).checked_sub(1)
    }

    /// A waiter left the queue from position `at`, `others` still waiting.
    pub fn left(at: usize, others: usize) {
        if others == 0 {
            return;
        }
        let counter = if at == 0 { &LEFT_FRONT } else { &LEFT_BEHIND };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// Tickets that took a slot out of order, and waiters that left the
    /// queue from its front and from behind it while others waited.
    pub fn queue_counts() -> (u64, u64, u64) {
        (
            OUT_OF_ORDER.load(Ordering::Relaxed),
            LEFT_FRONT.load(Ordering::Relaxed),
            LEFT_BEHIND.load(Ordering::Relaxed),
        )
    }

    /// Requesters waiting for slot `index`.
    pub fn waiters(index: usize) -> usize {
        SLOTS[index].state.lock().waiters.len()
    }

    pub fn offset() -> u64 {
        OFFSET.load(Ordering::Relaxed)
    }

    pub fn advance(ticks: u64) {
        OFFSET.fetch_add(ticks, Ordering::Relaxed);
    }

    pub fn set_server(server: Option<fn(usize)>) {
        *SERVER.lock() = server;
    }

    pub fn serving() -> bool {
        SERVER.lock().is_some()
    }

    /// Make every park a counted tick of the fake clock instead of a sleep:
    /// a test that expects a daemon *not* to park observes [`parks`] stay
    /// put, and one that regressed ends at its deadline instead of hanging.
    pub fn set_parkless(on: bool) {
        PARKLESS.store(on, Ordering::Relaxed);
        PARKS.store(0, Ordering::Relaxed);
    }

    /// Parks counted since [`set_parkless`].
    pub fn parks() -> u64 {
        PARKS.load(Ordering::Relaxed)
    }

    /// Whether this park is replaced by a tick of the fake clock.
    pub fn parked() -> bool {
        if !PARKLESS.load(Ordering::Relaxed) {
            return false;
        }
        PARKS.fetch_add(1, Ordering::Relaxed);
        advance(SLICE_TICKS);
        true
    }

    /// Put a request in slot `index`'s hands-to-be, as if a requester had
    /// just queued it and the daemon had not yet asked.
    pub fn hold_queued(index: usize) {
        let mut state = SLOTS[index].state.lock();
        state.busy = true;
        state.phase = Phase::Queued;
        state.request = Request::EMPTY;
        state.payload_len = 0;
        state.reply_cap = 0;
    }

    /// Whether slot `index` is held by a request [`hold_queued`] put there.
    pub fn held_queued(index: usize) -> bool {
        let state = SLOTS[index].state.lock();
        state.busy && state.request.tag == 0
    }

    /// The request [`hold_queued`] put in slot `index` was answered: the slot
    /// changes hands, to another such request when `again`, else to nobody.
    pub fn finish_held(index: usize, again: bool) {
        let mut state = SLOTS[index].state.lock();
        state.next_tag += 1;
        if !again {
            state.busy = false;
            state.phase = Phase::Idle;
        }
    }

    /// Whether the provider in slot `index` is still alive, and its timeouts.
    pub fn alive(index: usize) -> (bool, u64) {
        let state = SLOTS[index].state.lock();
        (state.alive, state.stats.timeouts)
    }

    /// Whether a request still waits in slot `index` for its daemon.
    pub fn queued(index: usize) -> bool {
        SLOTS[index].state.lock().phase == Phase::Queued
    }

    /// Run the fake daemon for slot `index`; false when none is installed.
    pub fn serve(index: usize) -> bool {
        let server = *SERVER.lock();
        server.map(|server| server(index)).is_some()
    }

    /// Give every slot back without touching the mount tables (between
    /// tests, which install their own tables).
    pub fn recycle_all() {
        for slot in SLOTS.iter() {
            let mut state = slot.state.lock();
            state.registered = false;
            state.alive = false;
            state.mounted = false;
            state.busy = false;
            state.stopping = false;
            state.phase = Phase::Idle;
            state.timeouts = 0;
            state.stats = Stats::default();
        }
        OFFSET.store(0, Ordering::Relaxed);
        undoom_all();
        for counter in [&OUT_OF_ORDER, &LEFT_FRONT, &LEFT_BEHIND] {
            counter.store(0, Ordering::Relaxed);
        }
        set_parkless(false);
        set_server(None);
    }
}

#[cfg(lazyos_tests)]
pub use fake::*;

#[cfg(not(lazyos_tests))]
pub fn offset() -> u64 {
    0
}

#[cfg(not(lazyos_tests))]
pub fn serving() -> bool {
    false
}

#[cfg(not(lazyos_tests))]
pub fn serve(_index: usize) -> bool {
    false
}

#[cfg(not(lazyos_tests))]
pub fn parked() -> bool {
    false
}

#[cfg(not(lazyos_tests))]
pub fn doomed() -> bool {
    false
}

#[cfg(not(lazyos_tests))]
pub fn took(_index: usize, _ticket: u64) {}

#[cfg(not(lazyos_tests))]
pub fn left(_at: usize, _others: usize) {}

#[cfg(not(lazyos_tests))]
pub fn ticket_taken(_ticket: u64) {}
