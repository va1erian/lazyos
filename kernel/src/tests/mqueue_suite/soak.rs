//! Sustained load: the queues give back what they took.

use core::sync::atomic::Ordering;

use super::waiting::{give_way_until, with_receiver, COUNT, NAME, SUM};
use super::*;

/// The heap bytes in use now.
fn heap() -> usize {
    crate::mem::heap_stats().used
}

/// Many messages of all sizes and priorities through one queue, checked
/// against a model.
pub fn messages() -> Result<(), String> {
    const STEPS: u32 = 60_000;
    world(|| {
        let fd = make("q", 10, 64)?;
        let quick = open("q", O_RDWR | O_NONBLOCK, 0, None).map_err(errno)?;
        let mut model: Vec<(u32, u32, usize)> = Vec::new();
        let mut random = 0x2545_F491u32;
        for step in 0..STEPS {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            if random & 1 == 0 {
                let (priority, len) = (random >> 8 & 7, 4 + (random >> 16 & 31) as usize);
                let mut data = alloc::vec![step as u8; len];
                data[..4].copy_from_slice(&step.to_le_bytes());
                let want = if model.len() < 10 { Ok(0) } else { Err(EAGAIN) };
                let got = send(quick, &data, priority);
                check!(got == want, "step {step}: send gave {got:?}");
                if got.is_ok() {
                    model.push((priority, step, len));
                }
            } else {
                // The first of the highest priority.
                let next = (0..model.len()).rev().max_by_key(|&at| model[at].0);
                let got = receive(quick, 64);
                let Some(at) = next else {
                    check!(got == Err(EAGAIN), "step {step}: {got:?}");
                    continue;
                };
                let (priority, id, len) = model.remove(at);
                let (got_priority, data) = got.map_err(errno)?;
                check!(
                    got_priority == priority && data.len() == len && data[..4] == id.to_le_bytes(),
                    "step {step}: {got_priority} {data:?} is not {id}"
                );
            }
        }
        check!(
            attributes(fd) == Ok([0, 10, 64, model.len() as i64]),
            "left"
        );
        Ok(())
    })
}

/// Queues made, filled and dropped, with and without a name and by closing
/// first or last.
pub fn queues() -> Result<(), String> {
    const ROUNDS: usize = 4_000;
    world(|| {
        let mut settled = 0;
        for round in 0..ROUNDS {
            let name = format!("q{}", round % 7);
            let fd = make(&name, 10, 512)?;
            for part in 0..(round % 11) as u32 {
                check!(send(fd, &[7; 300], part) == Ok(0), "send");
            }
            if round % 2 == 0 {
                check!(unlink(&name) == Ok(0), "unlink");
                check!(close(fd) == Ok(0), "close");
            } else {
                check!(close(fd) == Ok(0), "close");
                check!(unlink(&name) == Ok(0), "unlink");
            }
            let left = mqueue::usage(0);
            check!(left == (0, 0), "round {round} left {left:?}");
            if round == 50 {
                settled = heap();
            }
        }
        let grown = heap().saturating_sub(settled);
        check!(grown < 16 * 1024, "the heap grew by {grown} bytes");
        Ok(())
    })
}

/// A receiver that parks and is woken thousands of times, every message once.
pub fn waiters() -> Result<(), String> {
    const MESSAGES: u32 = 3_000;
    world(|| {
        let fd = make(NAME, 3, 8)?;
        with_receiver(fd, || {
            for number in 1..=MESSAGES {
                send(fd, b"m", number).map_err(errno)?;
            }
            give_way_until("the last", || COUNT.load(Ordering::Acquire) == MESSAGES)?;
            let want = u64::from(MESSAGES) * u64::from(MESSAGES + 1) / 2;
            let sum = SUM.load(Ordering::Acquire);
            check!(sum == want, "{sum}, not {want}");
            Ok(())
        })
    })
}

/// The whole life of a queue through the service, over and over.
pub fn through_messenger() -> Result<(), String> {
    const ROUNDS: usize = 1_500;
    world(|| {
        with_client(|client| {
            let data = alloc::vec![0x5A; 2048];
            let mut settled = 0;
            for round in 0..ROUNDS {
                client.create("s", 0o600, 4, 2048).map_err(say)?;
                for priority in 0..4 {
                    client.send("s", priority, &data, 0).map_err(say)?;
                }
                check!(code(client.send("s", 0, b"", 0)) == EAGAIN, "no end");
                for priority in (1..4).rev() {
                    let got = client.receive("s", 0).map_err(say)?;
                    check!(
                        got.priority == priority && got.data == data,
                        "round {round}"
                    );
                }
                client.remove("s").map_err(say)?;
                if round == 50 {
                    settled = heap();
                }
            }
            let grown = heap().saturating_sub(settled);
            check!(grown < 16 * 1024, "the heap grew by {grown} bytes");
            Ok(())
        })
    })
}
