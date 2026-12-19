//! Task switching end to end: kernel threads hand the CPU round a ring
//! through block, wake and yield, and resume where they left off; then a
//! soak of spawn, exit and reap on reused slots beside a ping-pong partner.
//!
//! Neutral cases: on x86-64 a switch swaps stacks on one CPU; on
//! WebAssembly (stage WA2) each task is a Worker of its own and a switch
//! hands the CPU from one Worker to another, so these are the cases that
//! check that hand-over (order, saved state, slot reuse, no leak).

use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use super::*;
use crate::task::wait::WaitQueue;
use crate::task::{PriorityClass, TaskState, WaitKind};

/// Threads in the ring.
const PLAYERS: usize = 3;
/// Where each player parks between its turns.
static QUEUES: [WaitQueue; PLAYERS] = [const { WaitQueue::new(WaitKind::Sleep) }; PLAYERS];
/// The order the players ran in: `LOG[n]` is the player of the n-th turn.
static LOG: [AtomicUsize; LOG_LEN] = [const { AtomicUsize::new(usize::MAX) }; LOG_LEN];
const LOG_LEN: usize = 64;
/// Turns taken so far (the next free entry of [`LOG`]).
static TURNS: AtomicUsize = AtomicUsize::new(0);
/// The round the kernel task started; a player checks it counted as many.
static ROUND: AtomicU64 = AtomicU64::new(0);
/// The first broken promise a player saw (0: none): its saved state or
/// its turn count was wrong when it resumed.
static BROKEN: AtomicU64 = AtomicU64::new(0);

/// A ring player: on each turn log itself, wake the next player, yield,
/// check its own state survived, and park. `I` is its place in the ring.
extern "C" fn player<const I: usize>() -> ! {
    let me = task::current();
    // State only this thread's stack holds: a switch must bring it back.
    let mut mine = [0x5157_0000_u64 + I as u64; 16];
    let mut turns = 0u64;
    loop {
        QUEUES[I].wait(me, None);
        turns += 1;
        let at = TURNS.fetch_add(1, Ordering::SeqCst);
        if let Some(entry) = LOG.get(at % LOG_LEN) {
            entry.store(I, Ordering::SeqCst);
        }
        if turns != ROUND.load(Ordering::SeqCst) {
            note_broken(1_000 + I as u64);
        }
        if let Some(next) = QUEUES.get(I + 1) {
            next.notify_one();
        }
        task::switch::yield_now();
        for (n, word) in mine.iter_mut().enumerate() {
            let word = core::hint::black_box(word);
            if *word != 0x5157_0000_u64 + I as u64 + turns - 1 {
                note_broken(2_000 + (I * 100 + n) as u64);
            }
            *word += 1;
        }
    }
}

fn note_broken(code: u64) {
    let _ = BROKEN.compare_exchange(0, code, Ordering::SeqCst, Ordering::SeqCst);
}

/// Spawn the ring and run each player to its first park.
fn start_ring() -> Result<[usize; PLAYERS], String> {
    let entries: [extern "C" fn() -> !; PLAYERS] = [player::<0>, player::<1>, player::<2>];
    let mut slots = [0; PLAYERS];
    for (i, entry) in entries.into_iter().enumerate() {
        slots[i] = task::kthread::spawn_kernel_thread("pingpong", entry, PriorityClass::Realtime)
            .map_err(|error| format!("spawn player {i}: {error}"))?;
    }
    for _ in 0..100 {
        if slots
            .iter()
            .zip(&QUEUES)
            .all(|(&slot, queue)| queue.contains(slot))
        {
            return Ok(slots);
        }
        task::switch::yield_now();
    }
    Err("the players did not all park".into())
}

/// End `slots`' threads and reap them as their parent.
fn stop(slots: &[usize]) -> Result<(), String> {
    task::harness::switch_current(task::KERNEL_TASK);
    for &slot in slots {
        task::harness::finish(slot, 0);
    }
    for queue in &QUEUES {
        queue.notify_all();
    }
    super::THREAD_QUEUE.notify_all();
    for _ in slots {
        check!(
            task::reap_child().is_some(),
            "a finished thread was not reapable"
        );
    }
    task::harness::reset();
    Ok(())
}

/// Three Realtime threads take turns round a ring, 1000 rounds: each
/// round the kernel task wakes the first, each wakes the next and yields,
/// and every player checks on resuming that its stack and turn count are
/// as it left them. The log must read 0, 1, 2 every round.
pub fn ring_order_and_state() -> Result<(), String> {
    const ROUNDS: u64 = 1000;
    super::fresh();
    TURNS.store(0, Ordering::SeqCst);
    ROUND.store(0, Ordering::SeqCst);
    BROKEN.store(0, Ordering::SeqCst);
    let slots = start_ring()?;
    let result = rounds(ROUNDS, &slots);
    stop(&slots)?;
    result
}

fn rounds(count: u64, slots: &[usize; PLAYERS]) -> Result<(), String> {
    for round in 1..=count {
        ROUND.store(round, Ordering::SeqCst);
        let first = TURNS.load(Ordering::SeqCst);
        check!(
            QUEUES[0].notify_one() == 1,
            "round {round}: player 0 was not parked"
        );
        // The players outrank the kernel task: it runs again once all three
        // have parked (a yield may come back early if the scheduler picks it
        // between their turns; a few more give them the CPU).
        for _ in 0..16 {
            task::switch::yield_now();
            if parked(slots) {
                break;
            }
        }
        check!(
            parked(slots),
            "round {round}: the players did not all park again"
        );
        let turns = TURNS.load(Ordering::SeqCst) - first;
        check!(
            turns == PLAYERS,
            "round {round}: {turns} turns, expected {PLAYERS}"
        );
        for n in 0..PLAYERS {
            let who = LOG[(first + n) % LOG_LEN].load(Ordering::SeqCst);
            check!(who == n, "round {round}: turn {n} was player {who}");
        }
        let broken = BROKEN.load(Ordering::SeqCst);
        check!(
            broken == 0,
            "round {round}: a player resumed wrong (code {broken})"
        );
        check!(
            task::current() == task::KERNEL_TASK,
            "round {round}: ended on slot {}",
            task::current()
        );
    }
    Ok(())
}

fn parked(slots: &[usize; PLAYERS]) -> bool {
    slots
        .iter()
        .zip(&QUEUES)
        .all(|(&slot, queue)| queue.contains(slot))
}

/// Exits of the soak's short-lived threads.
static EXITS: AtomicU64 = AtomicU64::new(0);

/// A thread that ends at once, as `exit` does.
extern "C" fn quitter() -> ! {
    EXITS.fetch_add(1, Ordering::SeqCst);
    task::finish_current(9);
    task::exit_cpu()
}

/// 20,000 rounds: spawn a thread that exits at once beside a long-lived
/// partner the kernel task wakes each round, run both, reap the first.
/// The spawns reuse slots (the first free one each time), every exit is
/// reaped with its status, the partner counts every wake, and the live
/// slots and kernel stacks come back to where they started.
pub fn spawn_exit_soak() -> Result<(), String> {
    super::fresh();
    EXITS.store(0, Ordering::SeqCst);
    let free = task::free_slots();
    let stacks = task::diag::live_kstacks();
    let partner = super::start_thread(super::counter, PriorityClass::Realtime)?;
    // The partner is stopped whatever the rounds found: a failed round
    // must not leave a parked realtime thread to the cases after it.
    let outcome = spawn_exit_rounds(partner);
    let stopped = super::stop_thread(partner);
    outcome?;
    stopped?;
    check!(
        task::free_slots() == free,
        "free slots {free} -> {}",
        task::free_slots()
    );
    let now = task::diag::live_kstacks();
    check!(now == stacks, "live kernel stacks {stacks} -> {now}");
    Ok(())
}

/// `spawn_exit_soak`'s rounds beside `partner`.
fn spawn_exit_rounds(partner: usize) -> Result<(), String> {
    const ROUNDS: u64 = 20_000;
    let base = super::RUNS.load(Ordering::SeqCst);
    let mut last = usize::MAX;
    let mut reused = 0u64;
    for round in 0..ROUNDS {
        let slot = task::kthread::spawn_kernel_thread("quitter", quitter, PriorityClass::Realtime)
            .map_err(|error| format!("round {round}: spawn: {error}"))?;
        reused += u64::from(slot == last);
        last = slot;
        check!(
            super::THREAD_QUEUE.notify_one() == 1,
            "round {round}: the partner was not parked"
        );
        for _ in 0..16 {
            task::switch::yield_now();
            if done(slot, partner) {
                break;
            }
        }
        check!(
            done(slot, partner),
            "round {round}: quitter {slot} or partner still running"
        );
        let runs = super::RUNS.load(Ordering::SeqCst) - base;
        check!(
            runs == round + 1,
            "round {round}: the partner ran {runs} times"
        );
        let reaped = task::reap_child();
        check!(
            reaped == Some((slot, 9)),
            "round {round}: reaped {reaped:?}, expected ({slot}, 9)"
        );
        if (round + 1) % 5_000 == 0 {
            crate::trace::test!("task_switch_spawn_exit_soak:INFO:rounds={}", round + 1);
        }
    }
    check!(
        EXITS.load(Ordering::SeqCst) == ROUNDS,
        "exits {}",
        EXITS.load(Ordering::SeqCst)
    );
    check!(
        reused >= ROUNDS / 2,
        "only {reused} of {ROUNDS} spawns reused the last slot"
    );
    Ok(())
}

fn done(quitter: usize, partner: usize) -> bool {
    task::harness::state(quitter) == Some(TaskState::Done) && super::THREAD_QUEUE.contains(partner)
}

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("task_switch_ring_order_and_state", ring_order_and_state),
    ("task_switch_spawn_exit_soak", spawn_exit_soak),
];
