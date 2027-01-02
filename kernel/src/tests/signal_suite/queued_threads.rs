//! Queued signals in a process with several threads, and across `execve`.

use super::queued::{holding, now, queue_to, RT};
use super::*;
use crate::task::signal::{bit, NoSignal, QUEUED_MAX, SIGCONT, SIGUSR1};

/// A thread of the current process, asleep in a call.
fn sleeper() -> Result<usize, String> {
    let thread = task::spawn_thread("sleeper", process::USER_STACK_TOP, 0, 0)
        .map_err(|error| format!("thread: {error}"))?;
    park(thread);
    Ok(thread)
}

fn park(thread: usize) {
    let wait = WaitKind::Block;
    let state = TaskState::Blocked {
        wait,
        deadline: None,
    };
    task::harness::set_state(thread, state);
}

fn woken(thread: usize) -> bool {
    task::harness::state(thread) == Some(TaskState::Runnable)
}

/// Each thread that waits is handed a signal of its own, in the order they wait,
/// and keeps it whatever is sent before it runs.
pub fn wake_one_waiter_each() -> Result<(), String> {
    holding(|me| {
        let [first, second] = [sleeper()?, sleeper()?];
        let waits = signal::harness::set_waiting;
        for round in 0..200u64 {
            for (thread, set) in [(first, bit(RT) | bit(RT + 1)), (second, bit(RT + 1))] {
                park(thread);
                waits(thread, set);
            }
            queue_to(me, RT + 1, round)?;
            check!(woken(first) && !woken(second), "round {round}: one signal");
            // Lower than the one it has, and nobody waits for it.
            queue_to(me, RT, 7)?;
            check!(!woken(second), "round {round}: woken for another's");
            queue_to(me, RT + 1, round + 1)?;
            check!(woken(second), "round {round}: the second sleeps on");
            let got = [waits(first, 0), waits(second, 0)];
            let want = [Some((RT + 1, round)), Some((RT + 1, round + 1))];
            check!(got == want, "round {round}: {got:?}");
            check!(now(u64::MAX) == Some((RT, 7)), "round {round}: the other");
            check!(now(u64::MAX).is_none(), "round {round}: one more");
        }
        Ok(())
    })
}

/// A signal that does nothing is not lost to who waits for it where another
/// thread lets it through.
pub fn keep_what_was_handed() -> Result<(), String> {
    holding(|me| {
        let [waiter, open] = [sleeper()?, sleeper()?];
        signal::set_blocked(open, 0);
        signal::set_action(me, RT, Disposition::Ignore).map_err(|error| format!("{error:?}"))?;
        for sig in [SIGCONT, RT] {
            park(waiter);
            signal::harness::set_waiting(waiter, bit(sig));
            for value in 1..=3 {
                queue_to(me, sig, value)?;
            }
            check!(woken(waiter) && !woken(open), "{sig}: who woke");
            let got = signal::harness::set_waiting(waiter, 0);
            check!(got == Some((sig, 1)), "{sig}: {got:?}");
            check!(signal::pending(me) == 0, "{sig} waits");
        }
        Ok(())
    })
}

/// A thread that is about to end takes no signal from the process, which may go
/// on without it (`execve` of another thread).
pub fn not_to_the_dying() -> Result<(), String> {
    holding(|me| {
        let dying = sleeper()?;
        signal::harness::set_waiting(dying, bit(RT));
        signal::harness::kill_thread(dying);
        queue_to(me, RT, 5)?;
        let got = signal::harness::set_waiting(dying, 0);
        check!(got.is_none(), "it was given {got:?}");
        check!(now(bit(RT)) == Some((RT, 5)), "the process lost it");
        queue_to(me, RT, 6)?;
        signal::harness::kill_thread(me);
        let none = signal::wait_for(bit(RT), Some(0)).map(|(sig, _)| sig);
        check!(none == Err(NoSignal::Interrupted), "it took {none:?}");
        check!(signal::pending(me) & bit(RT) != 0, "the process lost it");
        signal::harness::clear_pending(me);
        Ok(())
    })
}

/// The kernel's own signals wait once (they may not allocate), and what was sent
/// to threads that ended, zombies too, makes room for a `kill` as well.
pub fn kernel_and_kill() -> Result<(), String> {
    holding(|me| {
        let said = |error: signal::SignalError| format!("{error:?}");
        for _ in 0..3 {
            signal::send_to_slot(task::KERNEL_TASK, me, RT, SigInfo::kernel()).map_err(said)?;
        }
        check!(signal::queued(me) == 0, "{} wait", signal::queued(me));
        // A message queue's notices wait each: they come from a program's call.
        for value in 1..=3 {
            let info = SigInfo {
                code: signal::SI_MESGQ,
                addr: value,
                ..SigInfo::kernel()
            };
            signal::send_timer(me, RT + 1, info, false);
        }
        for value in 1..=3 {
            check!(now(bit(RT + 1)) == Some((RT + 1, value)), "notice {value}");
        }
        check!(now(bit(RT)).is_some() && now(bit(RT)).is_none(), "not once");
        for value in 0..=QUEUED_MAX as u64 {
            signal::send_tid(me, me, RT, SigInfo::queued(value)).map_err(said)?;
        }
        signal::thread_born(me, None);
        signal::set_blocked(me, u64::MAX);
        for _ in 0..3 {
            let info = SigInfo::sender(signal::SI_USER);
            signal::kill(me, me as i64, RT + 1, info).map_err(said)?;
        }
        check!(signal::queued(me) == 2, "{} wait", signal::queued(me));
        let zombie = sleeper()?;
        for value in 3..=QUEUED_MAX as u64 {
            signal::send_tid(me, zombie, RT, SigInfo::queued(value)).map_err(said)?;
        }
        task::harness::set_state(zombie, TaskState::Done);
        for value in 0..3 {
            queue_to(me, RT + 1, value)?;
        }
        check!(signal::queued(me) == 5, "{} wait", signal::queued(me));
        Ok(())
    })
}

/// `SIGCONT` that does nothing wakes no thread out of its sleep, although it is
/// kept for one that blocks it; and it does not wait when a thread lets it in.
pub fn quiet_continue() -> Result<(), String> {
    holding(|me| {
        let thread = sleeper()?;
        signal::set_blocked(thread, 0);
        queue_to(me, SIGCONT, 0)?;
        check!(!woken(thread), "it woke a thread");
        check!(signal::pending(me) == 0, "{:#x}", signal::pending(me));
        signal::set_blocked(thread, u64::MAX);
        queue_to(me, SIGCONT, 3)?;
        check!(!woken(thread), "it woke a thread that blocks it");
        check!(now(bit(SIGCONT)) == Some((SIGCONT, 3)), "it was not kept");
        Ok(())
    })
}

/// A stop takes back a `SIGCONT` that waits, for the process or for one thread, so
/// the one sent after it arrives with its own value, and once.
pub fn stop_drops_continue() -> Result<(), String> {
    holding(|me| {
        let thread = sleeper()?;
        signal::set_blocked(thread, u64::MAX);
        for stop in [20, 21, 22] {
            queue_to(me, SIGCONT, 1)?;
            signal::send_tid(me, thread, SIGCONT, SigInfo::queued(1))
                .map_err(|error| format!("{error:?}"))?;
            queue_to(me, stop, 0)?;
            let left = [signal::pending(me), signal::pending(thread)];
            check!(left == [bit(stop); 2], "after {stop}: {left:#x?}");
            queue_to(me, SIGCONT, 2)?;
            let left = [signal::pending(me), signal::pending(thread)];
            check!(left == [bit(SIGCONT); 2], "{stop} waits: {left:#x?}");
            check!(now(u64::MAX) == Some((SIGCONT, 2)), "{stop}: the old one");
            check!(now(u64::MAX).is_none(), "{stop}: one more");
        }
        Ok(())
    })
}

/// A process goes by its leader's number, also where a thread has a lower one.
pub fn leader_number() -> Result<(), String> {
    holding(|me| {
        let low = task::spawn_fork().map_err(|error| format!("{error}"))?;
        let leader = task::spawn_fork().map_err(|error| format!("{error}"))?;
        let aspace = task::aspace_of(low).ok_or("no address space")?;
        let of_leader = task::aspace_of(leader).ok_or("no address space")?;
        check!(low < leader, "{low} {leader}");
        task::harness::adopt(low, of_leader, leader, me);
        let ids = [signal::tgid_of(low), signal::tgid_of(leader)];
        task::harness::adopt(low, aspace, low, me);
        for slot in [low, leader] {
            task::harness::finish(slot, 0);
        }
        check!(ids == [leader; 2], "{ids:?}, not {leader}");
        Ok(())
    })
}

/// What waits for a thread, and for its process while the thread blocks it, still
/// waits when it starts another program: each one, in order.
pub fn across_exec() -> Result<(), String> {
    holding(|me| {
        let other = task::spawn_fork().map_err(|error| format!("{error}"))?;
        let old = task::aspace_of(me).ok_or("no address space")?;
        let new = task::aspace_of(other).ok_or("no address space")?;
        for (round, alone) in (0..40).flat_map(|round| [(round, true), (round, false)]) {
            for value in 1..=3 {
                let info = SigInfo::queued(value);
                signal::send_tid(me, me, RT, info).map_err(|error| format!("{error:?}"))?;
                queue_to(me, RT + 1, value)?;
            }
            // Timers' signals, first and between others: none goes along.
            for timer in [RT + 2, RT + 1] {
                let info = SigInfo::timer(1, 0, 8);
                signal::kill(me, me as i64, timer, info).map_err(|error| format!("{error:?}"))?;
            }
            queue_to(me, SIGUSR1, 9)?;
            signal::set_action(me, RT + 3, Disposition::Ignore)
                .map_err(|error| format!("{error:?}"))?;
            signal::set_blocked(me, !bit(SIGUSR1));
            signal::exec_pending(me, old, new, alone);
            signal::set_blocked(me, u64::MAX);
            task::harness::adopt(me, new, me, 0);
            let all = || (0..QUEUED_MAX).map_while(|_| now(u64::MAX));
            let came: Vec<_> = all().collect();
            let stays = signal::action(me, RT + 3) == Disposition::Ignore;
            check!(stays, "an ignored signal is not any more");
            task::harness::adopt(me, old, me, 0);
            let left = all().count();
            let sigs: &[u8] = if alone { &[RT, RT + 1] } else { &[RT] };
            let want: Vec<_> = sigs
                .iter()
                .flat_map(|&sig| (1..=3).map(move |value| (sig, value)))
                .collect();
            check!(came == want, "round {round}, {alone}: {came:?}");
            check!(left == if alone { 1 } else { 6 }, "{alone}: {left} stay");
            check!(signal::queued(me) == 0, "{} wait", signal::queued(me));
        }
        let nothing = signal::wait_for(u64::MAX, Some(0)).map(|_| ());
        check!(nothing == Err(NoSignal::TimedOut), "{nothing:?}");
        task::harness::finish(other, 0);
        Ok(())
    })
}
