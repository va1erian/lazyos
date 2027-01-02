//! Sustained load: the objects give back what they took.

use super::segments::{attach, detach, get, remove, users};
use super::*;

fn heap() -> usize {
    mem::heap_stats().used
}

/// After so many rounds nothing may grow.
const SETTLED: usize = 50;

/// Run `round` many times; nothing may pile up after the first few.
fn steadily(
    rounds: usize,
    mut round: impl FnMut(usize) -> Result<(), String>,
) -> Result<(), String> {
    let (mut bytes, mut frames) = (0, 0);
    for index in 0..rounds {
        round(index)?;
        if index == SETTLED {
            (bytes, frames) = (heap(), mem::frame_stats().free);
        }
    }
    let grown = heap().saturating_sub(bytes);
    check!(grown < 16 * 1024, "the heap grew by {grown} bytes");
    let lost = frames.saturating_sub(mem::frame_stats().free);
    check!(lost < 16, "{lost} frames are gone");
    Ok(())
}

/// Made, attached twice, forked, written to, and let go in every order.
pub fn segments() -> Result<(), String> {
    world(|| {
        steadily(1_500, |round| {
            let pages = 1 + round as u64 % 5;
            let id = get(round as u64, pages * PAGE, CREAT | 0o600).map_err(errno)?;
            let space = Space::new()?;
            space.enter();
            let one = attach(id, 0, 0).map_err(errno)?;
            let two = attach(id, 0, 0).map_err(errno)?;
            let last = (pages - 1) * PAGE;
            space.store(one + last, &round.to_le_bytes())?;
            let table = mem::clone_user_table(space.table()).ok_or("fork")?;
            let child = space.child(table);
            check!(users(id) == Ok(4), "{:?}", users(id));
            if round % 2 == 0 {
                check!(remove(id) == Ok(0), "remove");
            }
            check!(child.load(two + last, 8)? == round.to_le_bytes(), "child");
            if round % 3 == 0 {
                drop(child);
                space.enter();
                check!(detach(two) == Ok(0), "detach");
                drop(space);
            } else {
                drop(space);
                drop(child);
            }
            if round % 2 != 0 {
                check!(users(id) == Ok(0), "{:?}", users(id));
                check!(remove(id) == Ok(0), "remove");
            }
            check!(users(id) == Err(EINVAL), "round {round}: it stays");
            Ok(())
        })
    })
}

/// Messages of all sizes and types through one queue, checked against a model.
pub fn queue() -> Result<(), String> {
    const STEPS: usize = 50_000;
    world(|| {
        let id = new_queue()?;
        let mut model: Vec<(i64, u32, usize)> = Vec::new();
        let mut random = 0x2545_F491u32;
        steadily(STEPS, |step| {
            if step % 1_000 == SETTLED || step == STEPS - 1 {
                // Empty whenever the heap is looked at.
                while !model.is_empty() {
                    receive(id, 1024, 0, NOWAIT).map_err(errno)?;
                    model.pop();
                }
                check!(receive(id, 1, 0, NOWAIT) == Err(ENOMSG), "one more");
                return Ok(());
            }
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            let kind = i64::from(random >> 8 & 7) + 1;
            if random & 1 == 0 {
                let len = 4 + (random >> 16) as usize % 800;
                let mut data = alloc::vec![step as u8; len];
                data[..4].copy_from_slice(&(step as u32).to_le_bytes());
                let bytes: usize = model.iter().map(|message| message.2).sum();
                let want = match bytes + len <= 16384 {
                    true => Ok(0),
                    false => Err(EAGAIN),
                };
                let got = send(id, kind, &data, NOWAIT);
                check!(got == want, "step {step}: send gave {got:?}");
                if got.is_ok() {
                    model.push((kind, step as u32, len));
                }
                return Ok(());
            }
            let (pick, at) = match random >> 11 & 3 {
                0 => (0, (!model.is_empty()).then_some(0)),
                1 => (kind, model.iter().position(|message| message.0 == kind)),
                _ => {
                    let lowest = model.iter().map(|message| message.0).min();
                    let lowest = lowest.filter(|lowest| *lowest <= kind);
                    let at =
                        lowest.and_then(|low| model.iter().position(|message| message.0 == low));
                    (-kind, at)
                }
            };
            let got = receive(id, 1024, pick, NOWAIT);
            let Some(at) = at else {
                check!(got == Err(ENOMSG), "step {step}: {got:?}");
                return Ok(());
            };
            let (want, number, len) = model.remove(at);
            let (kind, data) = got.map_err(errno)?;
            check!(
                kind == want && data.len() == len && data[..4] == number.to_le_bytes(),
                "step {step}: not message {number}"
            );
            Ok(())
        })
    })
}

static LEFT: AtomicU64 = AtomicU64::new(0);
static SET_ID: AtomicU64 = AtomicU64::new(0);

/// Takes of the first semaphore and gives to the second.
extern "C" fn partner() -> ! {
    crate::arch::irq::disable();
    let id = SET_ID.load(Ordering::Acquire);
    while LEFT.load(Ordering::Acquire) > 0 {
        if semop(id, &[(0, -1, 0)]).is_err() || semop(id, &[(1, 1, 0)]).is_err() {
            break;
        }
        LEFT.fetch_sub(1, Ordering::AcqRel);
    }
    RETURNED.store(0, Ordering::Release);
    loop {
        crate::arch::irq::disable();
        PARKED.wait_ns(task::current(), None);
    }
}

/// Two tasks hand over to each other thousands of times, both parking.
pub fn hand_over() -> Result<(), String> {
    const ROUNDS: u64 = 3_000;
    world(|| {
        let id = new_set(2)?;
        SET_ID.store(id, Ordering::Release);
        LEFT.store(ROUNDS, Ordering::Release);
        RETURNED.store(PENDING, Ordering::Release);
        let class = PriorityClass::Normal;
        let slot = task::kthread::spawn_kernel_thread("partner", partner, class)
            .map_err(|error| format!("spawn: {error}"))?;
        let mut result = Ok(());
        for round in 0..ROUNDS {
            let time = [10u64, 0];
            let ops = op_bytes(&[(1, -1, 0)]);
            let given = semop(id, &[(0, 1, 0)]);
            let args = [id, ops.as_ptr() as u64, 1, time.as_ptr() as u64];
            let back = sys(SEMTIMEDOP, &args);
            if (given, back) != (Ok(0), Ok(0)) {
                result = Err(format!("round {round}: {given:?}, {back:?}"));
                break;
            }
        }
        if result.is_err() {
            sys(SEMCTL, &[id, 0, RMID, 0]).map_err(errno)?;
        }
        let ended = give_way_until("the partner", returned);
        task::harness::finish(slot, 0);
        PARKED.notify_all();
        result.and(ended)?;
        let values = [semctl(id, 0, GETVAL, 0), semctl(id, 1, GETVAL, 0)];
        check!(values == [Ok(0), Ok(0)], "{values:?}");
        Ok(())
    })
}

/// Processes that end with something to undo in several sets.
pub fn undo() -> Result<(), String> {
    world(|| {
        let sets = [new_set(4)?, new_set(4)?, new_set(4)?];
        for id in sets {
            for index in 0..4 {
                check!(semctl(id, index, SETVAL, 100) == Ok(0), "SETVAL");
            }
        }
        steadily(2_000, |round| {
            for (pid, id) in (1_000 + round % 7..).zip(sets) {
                let index = (round % 4) as u16;
                let op = |change| sem::Op {
                    index,
                    change,
                    nowait: true,
                    undo: true,
                };
                let ops = alloc::vec![op(-3), op(1), op(-5)];
                let until = crate::ipc::mqueue::Until::Forever;
                sem::operate(Id::ROOT, id as i32, ops, until)
                    .map_err(|error| format!("round {round}: {error:?}"))?;
                // Another that ends has nothing to do with it.
                sem::process_gone(pid);
                let now = semctl(id, u64::from(index), GETVAL, 0);
                check!(now == Ok(93), "round {round}: {now:?}");
            }
            sem::process_gone(task::current());
            for id in sets {
                let now = semctl(id, round as u64 % 4, GETVAL, 0);
                check!(now == Ok(100), "round {round}: {now:?} after all");
            }
            check!(sem::undo_entries() == 0, "round {round}: entries left");
            Ok(())
        })
    })
}

/// The whole life of each kind through the service, over and over.
pub fn through_messenger() -> Result<(), String> {
    world(|| {
        with_client(|client| {
            let data = alloc::vec![0x5A; 4096];
            let new = wire::OPEN_MODE_CREATE_NEW;
            steadily(1_000, |round| {
                let segment = client.open_segment(3, 8192, 0o600, new).map_err(say)?;
                let queue = client.open_queue(3, 0o600, new).map_err(say)?;
                let set = client.open_semaphores(3, 9, 0o600, new).map_err(say)?;
                client.write_segment(segment, 100, &data).map_err(say)?;
                let back = client.read_segment(segment, 100, 4096).map_err(say)?;
                check!(back == data, "round {round}: the segment");
                for kind in 1..=4 {
                    client.send(queue, kind, &data, 0).map_err(say)?;
                }
                check!(code(client.send(queue, 1, b"x", 0)) == EAGAIN, "no end");
                let got = client
                    .receive(queue, wire::SELECTION_EXACT, 3, 0)
                    .map_err(say)?;
                check!(got.data == data, "round {round}: the message");
                client.set_semaphores(set, 0, &[7; 9]).map_err(say)?;
                let all = client.read_semaphores(set).map_err(say)?.semaphores;
                check!(all.iter().all(|one| one.value == 7), "round {round}");
                for (kind, id) in [
                    (wire::OBJECT_KIND_SEGMENT, segment),
                    (wire::OBJECT_KIND_QUEUE, queue),
                    (wire::OBJECT_KIND_SEMAPHORES, set),
                ] {
                    client.remove(kind, id).map_err(say)?;
                }
                Ok(())
            })
        })
    })
}
