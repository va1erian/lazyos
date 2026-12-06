//! The endpoint waiter set and the descriptor-watcher mask walk set bits,
//! not every task slot (the 1024-slot walk that every send and call paid,
//! docs/perf/ipc-regression.md). These check that the bit walk names exactly
//! the registered slots, at word edges and at the top of the table, and
//! that a wake through it still reaches receivers in every word.

use super::*;
use crate::task::slotmask::{self, SlotMask};
use channels::harness as chan;

/// Slots at every word edge of the table, plus its first and last.
fn edge_slots() -> Vec<usize> {
    let mut slots = vec![0, 1, task::MAX_TASKS - 1];
    let mut word = 64;
    while word < task::MAX_TASKS {
        slots.extend([word - 1, word]);
        word += 64;
    }
    slots.sort_unstable();
    slots.dedup();
    slots
}

/// A small deterministic generator (xorshift64), so a failure replays.
fn next(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// `set_bits` yields exactly the set bits, ascending, for the empty and full
/// maps and for every edge slot alone.
pub fn waiter_bits_exact() -> Result<(), String> {
    let mut words = [0u64; slotmask::WORDS];
    check!(
        slotmask::set_bits(&words).next().is_none(),
        "empty map yields a slot"
    );
    for slot in edge_slots() {
        words = [0; slotmask::WORDS];
        words[slot / 64] |= 1 << (slot % 64);
        let seen: Vec<usize> = slotmask::set_bits(&words).collect();
        check!(seen == [slot], "slot {slot} alone walks as {seen:?}");
    }
    words = [u64::MAX; slotmask::WORDS];
    let all: Vec<usize> = slotmask::set_bits(&words).collect();
    let expected: Vec<usize> = (0..slotmask::WORDS * 64).collect();
    check!(all == expected, "a full map walks {} slots", all.len());
    Ok(())
}

/// An endpoint's waiter set names exactly the registered slots, across
/// every word, as registrations come and go.
pub fn waiter_set_registrations() -> Result<(), String> {
    fresh()?;
    let (_client, server) = channels::create().map_err(reason)?;
    let edges = edge_slots();
    for &slot in &edges {
        chan::set_waiter(server, slot, true).map_err(reason)?;
    }
    let seen = chan::endpoint_waiters(server).map_err(reason)?;
    check!(
        seen == edges,
        "registered {edges:?}, the set walks {seen:?}"
    );
    for &slot in edges.iter().step_by(2) {
        chan::set_waiter(server, slot, false).map_err(reason)?;
    }
    let left: Vec<usize> = edges.iter().copied().skip(1).step_by(2).collect();
    let seen = chan::endpoint_waiters(server).map_err(reason)?;
    check!(
        seen == left,
        "after removals expected {left:?}, the set walks {seen:?}"
    );
    for &slot in &left {
        chan::set_waiter(server, slot, false).map_err(reason)?;
    }
    check!(
        chan::total_waiters() == 0,
        "{} registrations leaked",
        chan::total_waiters()
    );
    fresh()
}

/// Random registrations against a plain model: the walk always agrees.
pub fn waiter_set_soak() -> Result<(), String> {
    const ROUNDS: usize = 200_000;
    fresh()?;
    let (_client, server) = channels::create().map_err(reason)?;
    let mut model = vec![false; task::MAX_TASKS];
    let mut state = 0x9e37_79b9_7f4a_7c15;
    for round in 0..ROUNDS {
        let slot = (next(&mut state) % task::MAX_TASKS as u64) as usize;
        let on = next(&mut state) & 1 == 1;
        chan::set_waiter(server, slot, on).map_err(reason)?;
        model[slot] = on;
        if round % 1000 == 999 {
            let seen = chan::endpoint_waiters(server).map_err(reason)?;
            let expected: Vec<usize> = (0..task::MAX_TASKS).filter(|&s| model[s]).collect();
            check!(
                seen == expected,
                "round {round}: walk disagrees with the model"
            );
        }
    }
    for slot in 0..task::MAX_TASKS {
        chan::set_waiter(server, slot, false).map_err(reason)?;
    }
    check!(
        chan::total_waiters() == 0,
        "{} registrations leaked",
        chan::total_waiters()
    );
    fresh()
}

/// The signal sweep's slot list walks the same bits: empty, each edge slot
/// alone, and all of them together.
pub fn signal_slot_list_walk() -> Result<(), String> {
    check!(
        task::signal::slot_list_walk(&[]).is_empty(),
        "an empty list walks a slot"
    );
    let edges = edge_slots();
    for &slot in &edges {
        let seen = task::signal::slot_list_walk(&[slot]);
        check!(seen == [slot], "slot {slot} alone walks as {seen:?}");
    }
    let mut shuffled = edges.clone();
    shuffled.reverse();
    let seen = task::signal::slot_list_walk(&shuffled);
    check!(seen == edges, "edges walk as {seen:?}");
    Ok(())
}

/// `SlotMask::assign` reports a change only when the bit flips (the
/// descriptor-watcher count rides on it), and its snapshot walks the bits.
pub fn slot_mask_assign() -> Result<(), String> {
    let mask = SlotMask::new();
    let top = task::MAX_TASKS - 1;
    check!(mask.assign(top, true), "first set of {top} is not a change");
    check!(!mask.assign(top, true), "second set of {top} is a change");
    check!(
        mask.assign(64, true) && mask.assign(0, true),
        "sets of 64 and 0"
    );
    let seen: Vec<usize> = mask.snapshot().iter().collect();
    check!(seen == [0, 64, top], "snapshot walks {seen:?}");
    check!(mask.assign(64, false), "clear of 64 is not a change");
    check!(!mask.assign(64, false), "second clear of 64 is a change");
    check!(
        !mask.assign(task::MAX_TASKS, true),
        "an out-of-range slot changed"
    );
    check!(
        mask.assign(0, false) && mask.assign(top, false),
        "final clears"
    );
    check!(!mask.any(), "mask not empty after clearing");
    Ok(())
}

/// Random descriptor-watcher flags against a plain model: the mask walks
/// exactly the flagged slots (every word, slots past 63 included) and the
/// count `wake_fd_watchers` gates on stays equal to them.
pub fn fd_watcher_soak() -> Result<(), String> {
    const ROUNDS: usize = 200_000;
    check!(
        channels::fd_watchers() == 0,
        "{} watchers before the soak",
        channels::fd_watchers()
    );
    let mut model = vec![false; task::MAX_TASKS];
    let mut state = 0x2545_f491_4f6c_dd1d;
    for round in 0..ROUNDS {
        let slot = (next(&mut state) % task::MAX_TASKS as u64) as usize;
        let on = next(&mut state) & 1 == 1;
        channels::set_fd_watcher(slot, on);
        model[slot] = on;
        if round % 1000 == 999 {
            let expected: Vec<usize> = (0..task::MAX_TASKS).filter(|&s| model[s]).collect();
            check!(
                channels::fd_watchers() == expected.len(),
                "round {round}: count {} for {} flags",
                channels::fd_watchers(),
                expected.len()
            );
            check!(
                channels::fd_watcher_slots() == expected,
                "round {round}: the mask disagrees with the model"
            );
        }
    }
    for slot in 0..task::MAX_TASKS {
        channels::forget_fd_watcher(slot);
    }
    check!(
        channels::fd_watchers() == 0 && channels::fd_watcher_slots().is_empty(),
        "{} watchers left",
        channels::fd_watchers()
    );
    Ok(())
}

/// `wake_fd_watchers` wakes a descriptor watcher parked past slot 63 and
/// leaves a task parked on the same queue without a watch alone.
pub fn fd_watcher_wake_high_slot() -> Result<(), String> {
    fresh()?;
    let mut slots = Vec::new();
    while slots.last().is_none_or(|&slot| slot < 64) {
        task::harness::switch_current(task::KERNEL_TASK);
        let slot = task::spawn_fork().map_err(|error| format!("spawn: {error}"))?;
        slots.push(slot);
        check!(slots.len() <= 128, "no slot past 63 in {slots:?}");
    }
    task::harness::switch_current(task::KERNEL_TASK);
    let (bystander, watcher) = (slots[0], slots[slots.len() - 1]);
    chan::park_on_messenger(bystander);
    chan::park_on_messenger(watcher);
    channels::set_fd_watcher(watcher, true);
    channels::wake_fd_watchers();
    let woken = task::harness::state(watcher) == Some(TaskState::Runnable)
        && task::harness::take_wake_reason(watcher) == Some(WakeReason::Woken);
    let left = matches!(
        task::harness::state(bystander),
        Some(TaskState::Blocked { .. })
    );
    channels::forget_fd_watcher(watcher);
    channels::wake_parked(bystander);
    for &slot in &slots {
        channels::forget_task(slot);
        task::harness::finish(slot, 0);
    }
    while task::reap_child().is_some() {}
    check!(woken, "watcher {watcher} was not woken");
    check!(left, "bystander {bystander} was woken too");
    check!(
        channels::fd_watchers() == 0,
        "{} watchers left",
        channels::fd_watchers()
    );
    fresh()
}

/// One delivery wakes receivers parked on its endpoint in several words of
/// the waiter set, slots past 64 included.
pub fn wake_spans_words() -> Result<(), String> {
    const RECEIVERS: usize = 80;
    fresh()?;
    let (client, server) = channels::create().map_err(reason)?;
    let mut slots = Vec::with_capacity(RECEIVERS);
    for index in 0..RECEIVERS {
        task::harness::switch_current(task::KERNEL_TASK);
        let slot = task::spawn_fork().map_err(|error| format!("spawn {index}: {error}"))?;
        chan::park_receiver(slot, server, None).map_err(reason)?;
        slots.push(slot);
    }
    task::harness::switch_current(task::KERNEL_TASK);
    check!(
        slots.iter().any(|&slot| slot >= 64),
        "no receiver past slot 63: {slots:?}"
    );
    channels::send(client, &parcel(5, 0, "all")?).map_err(reason)?;
    for &slot in &slots {
        check!(
            task::harness::state(slot) == Some(TaskState::Runnable)
                && task::harness::take_wake_reason(slot) == Some(WakeReason::Woken),
            "receiver {slot} was not woken: {:?}",
            task::harness::state(slot)
        );
    }
    check!(
        chan::total_waiters() == 0,
        "{} registrations left",
        chan::total_waiters()
    );
    for slot in slots {
        channels::forget_task(slot);
        task::harness::finish(slot, 0);
    }
    while task::reap_child().is_some() {}
    fresh()
}
