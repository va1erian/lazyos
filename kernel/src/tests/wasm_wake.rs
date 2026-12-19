//! The page's input as an interrupt (stage WA3, `arch::wasm::gates`'s
//! `device_interrupt`): a sleeper the bell wakes takes the ring's records
//! with the mask open again after, takes a tick that fell due meanwhile,
//! and holds over many wakes; `input::sleep` itself wakes at once for
//! waiting records; and the ring holds over a long soak.

use super::wasm_page::{feed, finish, fresh_input, key, place, shape};
use super::*;
use crate::arch::{irq, time, timer};
use crate::input::bus::{self, kind, value, RawEvent};
use crate::input::mouse;
use crate::platform::input;

pub const CASES: &[(&str, Test)] = &[
    ("wasm_wake_takes_records", wake_takes_records),
    ("wasm_wake_takes_a_due_tick", wake_takes_a_due_tick),
    ("wasm_wake_soak", wake_soak),
    ("wasm_wake_waiting_page_keeps_keys", waiting_page_keeps_keys),
    ("wasm_wake_drain_is_bounded", drain_is_bounded),
    ("wasm_wake_sleep_wakes_on_records", sleep_wakes_on_records),
    ("wasm_wake_input_soak", input_soak),
];

/// Run `body` with the tick running and the mask closed, as a CPU inside
/// the kernel; put both back after.
fn with_tick<T>(body: impl FnOnce() -> T) -> T {
    task::harness::reset();
    task::harness::switch_current(task::KERNEL_TASK);
    task::set_blocked(false);
    let held = timer::tick_held();
    timer::set_tick_held(false);
    irq::disable();
    let result = body();
    irq::disable();
    timer::set_tick_held(held);
    result
}

/// Every record on the bus for `consumer`.
fn bus_records(consumer: usize) -> Result<Vec<RawEvent>, String> {
    let mut out = Vec::new();
    bus::drain(consumer, task::KERNEL_TASK, usize::MAX, &mut out).map_err(|e| format!("{e:?}"))?;
    Ok(out)
}

/// A key typed while the CPU is in the kernel (the mask closed) is taken
/// by the next `wait`, at once, which returns with the mask open.
fn wake_takes_records() -> Result<(), String> {
    let consumer = fresh_input()?;
    let (waited, on, pending) = with_tick(|| {
        input::push_for_test(&[key(0x1e), key(0x9e)]);
        let started = time::monotonic_ns();
        irq::wait();
        (
            time::monotonic_ns() - started,
            irq::enabled(),
            input::pending(),
        )
    });
    let keys = shape(&bus_records(consumer)?, &[kind::KEY]);
    finish();
    check!(on, "`wait` returned with interrupts off");
    check!(!pending, "the records still wait");
    check!(waited < 100_000_000, "the wake took {waited} ns");
    let a = |v| (kind::KEY, 0x04, v);
    check!(
        keys == [a(value::PRESS), a(value::RELEASE)],
        "the bus has {keys:?}"
    );
    Ok(())
}

/// A tick that fell due while the mask was closed is taken by the wake the
/// input caused, not left for the wake after (input faster than the tick
/// would starve it).
fn wake_takes_a_due_tick() -> Result<(), String> {
    fresh_input()?;
    let (before, after) = with_tick(|| {
        // Three of the tick's 10 ms periods, the mask closed, on the host's
        // clock (`monotonic_ns` stops at the tick's end while none is taken).
        let started = time::cycles();
        while time::cycles() - started < 30_000_000 {
            core::hint::spin_loop();
        }
        let before = task::ticks();
        input::push_for_test(&[key(0x1e), key(0x9e)]);
        irq::wait();
        (before, task::ticks())
    });
    finish();
    check!(after > before, "no tick with the wake: {before} -> {after}");
    Ok(())
}

/// 2,000 wakes, each by two records: every record taken, none lost, the
/// mask open after each.
fn wake_soak() -> Result<(), String> {
    let consumer = fresh_input()?;
    let (taken, _, losses) = input::counts_for_test();
    // The bus holds a few hundred records: each wake's are read off it.
    let (closed, presses) = with_tick(|| {
        let (mut closed, mut presses) = (0, 0);
        for _ in 0..2_000 {
            irq::disable();
            input::push_for_test(&[key(0x1e), key(0x9e)]);
            irq::wait();
            closed += usize::from(!irq::enabled());
            let keys = shape(&bus_records(consumer)?, &[kind::KEY]);
            presses += keys.iter().filter(|k| k.2 == value::PRESS).count();
        }
        Ok::<_, String>((closed, presses))
    })?;
    let (after, _, lost) = input::counts_for_test();
    finish();
    check!(closed == 0, "{closed} wakes left the mask closed");
    check!(after - taken == 4_000, "took {} records", after - taken);
    check!(lost == losses, "{} losses", lost - losses);
    check!(presses == 2_000, "{presses} presses on the bus");
    Ok(())
}

/// A page that only waits for room (a pointer refused, no key lost) has
/// its word cleared by the next drain, and no key is let go.
fn waiting_page_keeps_keys() -> Result<(), String> {
    let consumer = fresh_input()?;
    feed(consumer, &[key(0x1e)])?;
    let (_, _, losses) = input::counts_for_test();
    let word = irq::without(|| {
        input::set_lost_for_test(input::WAITS);
        let pending = input::pending();
        input::drain();
        (pending, input::lost_for_test())
    });
    let keys = shape(&bus_records(consumer)?, &[kind::KEY]);
    let (_, _, after) = input::counts_for_test();
    finish();
    check!(word == (true, 0), "pending and the word after: {word:?}");
    check!(keys.is_empty(), "keys after a wait: {keys:?}");
    check!(after == losses, "losses went {losses} -> {after}");
    Ok(())
}

/// A full ring takes several drains of a batch each (the mask is closed
/// for a batch, not a ring), in order; a loss told behind it lets the key
/// go only after the last batch, when its word is cleared.
fn drain_is_bounded() -> Result<(), String> {
    let consumer = fresh_input()?;
    let mut records = alloc::vec![key(0x1e)];
    // Records of no port: counted and dropped, nothing on the bus.
    records.resize(input::SLOTS, input::record(3, 0));
    irq::without(|| {
        input::push_for_test(&records);
        input::set_lost_for_test(input::LOSS);
    });
    // Each drain, what it took, the lost word after it and its keys.
    let mut drains = alloc::vec::Vec::new();
    loop {
        let (taken, word) = irq::without(|| (input::drain(), input::lost_for_test()));
        if taken == 0 {
            break;
        }
        drains.push((taken, word, shape(&bus_records(consumer)?, &[kind::KEY])));
    }
    finish();
    let a = |v| alloc::vec![(kind::KEY, 0x04, v)];
    let (batch, none) = (input::BATCH, alloc::vec::Vec::new());
    let wanted = [
        (batch, 1, a(value::PRESS)),
        (batch, 1, none.clone()),
        (batch, 1, none),
        (batch, 0, a(value::RELEASE)),
    ];
    check!(drains == wanted, "drains (taken, word, keys): {drains:?}");
    Ok(())
}

/// A sleep with records waiting returns at once (well under its 10 s);
/// an idle one sleeps its 2 ms. Both timed on the host's clock
/// (`cycles`): `monotonic_ns` holds still at the end of a period while a
/// tick is overdue (a slow host), so it could read a 10 s sleep as short
/// and a real 2 ms one as a few microseconds.
fn sleep_wakes_on_records() -> Result<(), String> {
    fresh_input()?;
    let slept = irq::without(|| {
        input::push_for_test(&[key(0)]);
        let started = crate::arch::time::cycles();
        input::sleep(10_000_000_000);
        let slept = crate::arch::time::cycles().wrapping_sub(started);
        input::drain();
        slept
    });
    let started = crate::arch::time::cycles();
    input::sleep(2_000_000);
    let idle = crate::arch::time::cycles().wrapping_sub(started);
    finish();
    check!(
        slept < 100_000_000,
        "a sleep with records waiting took {slept} ns"
    );
    check!(idle >= 1_000_000, "an idle 2 ms sleep took {idle} ns");
    Ok(())
}

/// 100,000 records in batches: every one taken, none lost, the keyboard
/// balanced, the pointer where the last place put it.
fn input_soak() -> Result<(), String> {
    let consumer = fresh_input()?;
    let (taken, _, losses) = input::counts_for_test();
    let mut presses = 0usize;
    let mut out = Vec::new();
    for round in 0..1_000u32 {
        let mut batch = Vec::with_capacity(100);
        for step in 0..48 {
            batch.push(key(if step % 2 == 0 { 0x1e } else { 0x9e }));
        }
        for step in 0..52 {
            batch.push(place((round * 7 + step) % 1024, (round + step * 3) % 768));
        }
        out.extend(feed(consumer, &batch)?);
        presses += shape(&out, &[kind::KEY])
            .iter()
            .filter(|k| k.2 == value::PRESS)
            .count();
        out.clear();
    }
    let (after, _, lost) = input::counts_for_test();
    let state = mouse::state();
    finish();
    check!(after - taken == 100_000, "took {} records", after - taken);
    check!(lost == losses, "{} losses", lost - losses);
    check!(presses == 24_000, "{presses} presses on the bus");
    let last = ((999 * 7 + 51) % 1024, (999 + 51 * 3) % 768);
    check!(
        (state.x, state.y) == last,
        "pointer at ({}, {})",
        state.x,
        state.y
    );
    Ok(())
}
