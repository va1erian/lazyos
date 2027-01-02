//! Many calls that wait for one set, arranged so that each that is let through
//! makes the others worth another try.

use super::*;
use core::sync::atomic::AtomicUsize;

/// How many wait for both semaphores at once, and how many raise one of them by
/// turns when they get the other.
const STUCK: usize = 30;
const CHAIN: usize = 30;
const ALL: usize = STUCK + CHAIN;

static SET_ID: AtomicU64 = AtomicU64::new(0);
static STARTED: AtomicUsize = AtomicUsize::new(0);
/// Of the stuck ones and of the chain: whose call returned.
static STUCK_BACK: AtomicUsize = AtomicUsize::new(0);
static CHAIN_BACK: AtomicUsize = AtomicUsize::new(0);

/// What the caller that comes as number `index` does.
fn ops(index: usize) -> Vec<(u16, i16, u16)> {
    if index < STUCK {
        // Long, and nearly all of it possible.
        let mut ops = alloc::vec![(2, 0, 0); 98];
        ops.extend([(0, -1, 0), (1, -1, 0)]);
        return ops;
    }
    match (index - STUCK) % 2 {
        0 => alloc::vec![(0, -1, 0), (1, 1, 0)],
        _ => alloc::vec![(1, -1, 0), (0, 1, 0)],
    }
}

extern "C" fn member() -> ! {
    crate::arch::irq::disable();
    let index = STARTED.fetch_add(1, Ordering::AcqRel);
    // Its outcome is seen in the values, and in who is back.
    let _ = semop(SET_ID.load(Ordering::Acquire), &ops(index));
    match index < STUCK {
        true => STUCK_BACK.fetch_add(1, Ordering::AcqRel),
        false => CHAIN_BACK.fetch_add(1, Ordering::AcqRel),
    };
    loop {
        crate::arch::irq::disable();
        PARKED.wait_ns(task::current(), None);
    }
}

fn waiting(id: u64) -> u64 {
    let count = |semaphore| semctl(id, semaphore, GETNCNT, 0).unwrap_or(0);
    count(0) + count(1)
}

/// One that raises the value does not do the work of all: those it lets through
/// go on with it, and in the end all of it is done.
pub fn in_turns() -> Result<(), String> {
    world(|| {
        for round in 0..3 {
            let id = new_set(3)?;
            SET_ID.store(id, Ordering::Release);
            for count in [&STARTED, &STUCK_BACK, &CHAIN_BACK] {
                count.store(0, Ordering::Release);
            }
            let mut slots = Vec::new();
            let outcome = crowd(id, &mut slots);
            let _ = semctl(id, 0, RMID, 0);
            let back = || STUCK_BACK.load(Ordering::Acquire) + CHAIN_BACK.load(Ordering::Acquire);
            let ended = give_way_until("the rest", || back() == slots.len());
            for slot in slots {
                task::harness::finish(slot, 0);
            }
            PARKED.notify_all();
            outcome
                .and(ended)
                .map_err(|error| format!("round {round}: {error}"))?;
        }
        Ok(())
    })
}

fn crowd(id: u64, slots: &mut Vec<usize>) -> Result<(), String> {
    for index in 0..ALL {
        let slot = task::kthread::spawn_kernel_thread("crowd", member, PriorityClass::Normal)
            .map_err(|error| format!("spawn: {error}"))?;
        slots.push(slot);
        give_way_until("a member", || waiting(id) == index as u64 + 1)?;
    }
    let before = sem::attempts();
    check!(semop(id, &[(0, 1, 0)]) == Ok(0), "raise");
    let tried = sem::attempts() - before;
    check!(tried <= 2 * STUCK, "{tried} attempts in one call");
    let done = || CHAIN_BACK.load(Ordering::Acquire) == CHAIN;
    give_way_until("the chain", done)?;
    let stuck = STUCK_BACK.load(Ordering::Acquire);
    check!(stuck == 0, "{stuck} got through");
    check!(waiting(id) == STUCK as u64, "{} wait", waiting(id));
    let values = [0, 1].map(|index| semctl(id, index, GETVAL, 0));
    check!(values == [Ok(1), Ok(0)], "{values:?}");
    // And the other for one of those.
    check!(semop(id, &[(1, 1, 0)]) == Ok(0), "raise the other");
    let one = || STUCK_BACK.load(Ordering::Acquire) == 1;
    give_way_until("one of the stuck", one)
}
