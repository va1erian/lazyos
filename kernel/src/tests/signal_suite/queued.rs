//! Signals that wait more than once and carry a value (`rt_sigqueueinfo`), and
//! taking one instead of having it delivered (`rt_sigtimedwait`,
//! `os.lazy.signal.v1`).

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use super::*;
use crate::arch::time::monotonic_ns;
use crate::ipc::credentials::{self, Cred};
use crate::task::signal::{bit, NoSignal, SignalError, QUEUED_MAX, SIGCHLD, SIGCONT, SIGUSR1};
use crate::tests::mqueue_suite::notify::process;
use crate::tests::vfs_client::{code, published, Direct};
use messenger_generated::os_lazy_signal_v1 as wire;

/// A real-time signal.
pub(super) const RT: u8 = 40;
const SIGTIMEDWAIT: u64 = 128;
const SIGQUEUEINFO: u64 = 129;
const TKILL: u64 = 200;
const TGKILL: u64 = 234;
const TGSIGQUEUEINFO: u64 = 297;

const fn errno(code: i64) -> u64 {
    (-code) as u64
}
const EPERM: u64 = errno(1);
const ESRCH: u64 = errno(3);
const EAGAIN: u64 = errno(11);
const EFAULT: u64 = errno(14);
const EINVAL: u64 = errno(22);

pub(super) fn sys(nr: u64, args: [u64; 4]) -> u64 {
    process::linux::dispatch_args_for_test(nr, args[0], args[1], args[2], args[3])
}

/// A `siginfo_t` that says `code` and `value`, and lies about its sender.
fn info(code: i32, value: u64) -> [u64; 16] {
    let mut words = [u64::MAX; 16];
    words[1] = u64::from(code as u32);
    words[2] = 4242 | 4343 << 32;
    words[3] = value;
    words
}

pub(super) fn queue_to(slot: usize, sig: u8, value: u64) -> Result<(), String> {
    let info = SigInfo::queued(value);
    signal::kill(task::current(), slot as i64, sig, info)
        .map_err(|error| format!("queue {sig} for {slot}: {error:?}"))
}

/// Take one of `set` without waiting: its number and value.
pub(super) fn now(set: u64) -> Option<(u8, u64)> {
    signal::wait_for(set, Some(0))
        .ok()
        .map(|(sig, info)| (sig, info.addr))
}

/// Run `body` as a process of its own that blocks every signal. It runs on the
/// kernel task's stack, so that task must not be picked while the process waits.
pub(super) fn holding(body: impl FnOnce(usize) -> Result<(), String>) -> Result<(), String> {
    fresh()?;
    let me = process()?;
    signal::set_blocked(me, u64::MAX);
    let parked = TaskState::Blocked {
        wait: WaitKind::Signal,
        deadline: None,
    };
    task::harness::set_state(task::KERNEL_TASK, parked);
    let result = body(me);
    task::harness::set_state(task::KERNEL_TASK, TaskState::Runnable);
    task::harness::switch_current(task::KERNEL_TASK);
    task::harness::reset();
    signal::harness::reset();
    result
}

/// A real-time signal waits as often as it was sent and comes in that order; a
/// standard one waits once, as what it was first.
pub fn wait_in_order() -> Result<(), String> {
    holding(|me| {
        for value in 1..=5 {
            queue_to(me, RT, value)?;
            queue_to(me, SIGUSR1, value)?;
        }
        queue_to(me, RT - 1, 9)?;
        check!(signal::queued(me) == 4, "{} wait", signal::queued(me));
        check!(now(u64::MAX) == Some((SIGUSR1, 1)), "the lowest first");
        check!(now(bit(SIGUSR1)).is_none(), "a standard signal twice");
        check!(now(u64::MAX) == Some((RT - 1, 9)), "the next lowest");
        for value in 1..=5 {
            let got = now(bit(RT));
            check!(got == Some((RT, value)), "{got:?} for {value}");
        }
        check!(now(u64::MAX).is_none(), "one more");
        check!(signal::pending(me) == 0, "still pending");
        Ok(())
    })
}

/// What is sent to a thread is that thread's, and goes with it: the next task
/// in its slot does not get it.
pub fn of_a_thread() -> Result<(), String> {
    holding(|me| {
        for value in 1..=3 {
            let info = SigInfo::queued(10 + value);
            signal::send_tid(me, me, RT, info).map_err(|error| format!("{error:?}"))?;
            queue_to(me, RT, value)?;
        }
        // Its own first, as on Linux.
        for value in [11, 12, 13, 1, 2, 3] {
            let got = now(bit(RT));
            check!(got == Some((RT, value)), "{got:?} for {value}");
        }
        for value in 1..=3 {
            let info = SigInfo::queued(value);
            signal::send_tid(me, me, RT, info).map_err(|error| format!("{error:?}"))?;
        }
        signal::thread_born(me, None);
        signal::set_blocked(me, u64::MAX);
        check!(now(bit(RT)).is_none(), "a dead thread's signal");
        // And they make room when it is needed.
        for value in 0..=QUEUED_MAX as u64 {
            queue_to(me, RT, value)?;
        }
        check!(signal::queued(me) == QUEUED_MAX, "{}", signal::queued(me));
        Ok(())
    })
}

/// When no more fit `sigqueue` is told so, and `kill` is not, as on Linux.
pub fn limit() -> Result<(), String> {
    holding(|me| {
        for value in 0..=QUEUED_MAX as u64 {
            queue_to(me, RT, value)?;
        }
        let more = signal::kill(me, me as i64, RT, SigInfo::queued(0));
        check!(more == Err(SignalError::Full), "{more:?}");
        let words = info(-1, 5);
        let ret = sys(
            SIGQUEUEINFO,
            [me as u64, u64::from(RT), words.as_ptr() as u64, 0],
        );
        check!(ret == EAGAIN, "{ret:#x}");
        let killed = signal::kill(me, me as i64, RT, SigInfo::sender(0));
        check!(killed == Ok(()), "kill: {killed:?}");
        // Another signal still has its place.
        queue_to(me, RT + 1, 7)?;
        for value in 0..=QUEUED_MAX as u64 {
            check!(now(bit(RT)) == Some((RT, value)), "{value} is gone");
        }
        check!(now(u64::MAX) == Some((RT + 1, 7)), "the other one");
        check!(now(u64::MAX).is_none(), "the one too many");
        Ok(())
    })
}

/// Ignoring a signal forgets every one that waits, and a signal that is ignored
/// waits all the same while it is blocked, for who takes it by hand.
pub fn ignored() -> Result<(), String> {
    holding(|me| {
        let set =
            |sig, action| signal::set_action(me, sig, action).map_err(|error| format!("{error:?}"));
        for value in 1..=3 {
            queue_to(me, RT, value)?;
        }
        set(RT, Disposition::Ignore)?;
        check!(signal::pending(me) == 0, "{:#x}", signal::pending(me));
        check!(signal::queued(me) == 0, "{} wait", signal::queued(me));
        queue_to(me, RT, 4)?;
        check!(now(bit(RT)) == Some((RT, 4)), "blocked and ignored");
        queue_to(me, SIGCONT, 5)?;
        check!(now(bit(SIGCONT)) == Some((SIGCONT, 5)), "SIGCONT");
        signal::set_blocked(me, 0);
        queue_to(me, RT, 6)?;
        check!(signal::pending(me) == 0, "ignored, and it waits");
        set(SIGCHLD, Disposition::Default)
    })
}

/// The calls themselves: what they pass on, and what they refuse.
pub fn calls() -> Result<(), String> {
    holding(|me| {
        let (pid, sig, set) = (me as u64, u64::from(RT), bit(RT));
        let at = |words: &[u64; 16]| words.as_ptr() as u64;
        let take = |out: &mut [u64; 16], time: &[u64; 2], size| {
            let args = [&raw const set as u64, out.as_mut_ptr() as u64];
            sys(SIGTIMEDWAIT, [args[0], args[1], time.as_ptr() as u64, size])
        };
        let (mut out, zero) = ([7u64; 16], [0u64; 2]);
        let said = info(-1, 0x1234_5678_9abc);
        // To itself a program may say what it likes, `kill`'s code too.
        for code in [-1, 0, -6] {
            let said = info(code, 0x1234_5678_9abc);
            for (nr, args) in [
                (SIGQUEUEINFO, [pid, sig, at(&said), 0]),
                (TGSIGQUEUEINFO, [pid, pid, sig, at(&said)]),
            ] {
                let ret = sys(nr, args);
                check!(ret == 0, "{nr} with {code}: {ret:#x}");
                let ret = take(&mut out, &zero, 8);
                check!(ret == sig, "taken {ret:#x}");
                let code = u64::from(code as u32);
                check!(out[..4] == [sig, code, said[2], said[3]], "{out:x?}");
                check!(out[4..] == [0; 12], "{out:x?}");
            }
        }
        // And a timer's: each waits all the same.
        for value in 1..=3 {
            let said = info(signal::SI_TIMER, value);
            check!(sys(SIGQUEUEINFO, [pid, sig, at(&said), 0]) == 0, "{value}");
        }
        for value in 1..=3 {
            check!(now(set) == Some((RT, value)), "{value} of a false timer");
        }
        check!(take(&mut out, &zero, 8) == EAGAIN, "none left");
        check!(take(&mut out, &zero, 4) == EINVAL, "a small set");
        for bad in [[0, 1_000_000_000], [u64::MAX, 0]] {
            check!(take(&mut out, &bad, 8) == EINVAL, "{bad:?}");
        }
        for (nr, args, want) in [
            (SIGQUEUEINFO, [pid, 65, at(&said), 0], EINVAL),
            (SIGQUEUEINFO, [pid, 0, at(&said), 0], 0),
            (SIGQUEUEINFO, [1023, sig, at(&said), 0], ESRCH),
            (SIGQUEUEINFO, [pid.wrapping_neg(), sig, at(&said), 0], ESRCH),
            (TGSIGQUEUEINFO, [pid, 1023, sig, at(&said)], ESRCH),
            (TGSIGQUEUEINFO, [0, pid, sig, at(&said)], EINVAL),
            (TGSIGQUEUEINFO, [pid, u64::MAX, sig, at(&said)], EINVAL),
            (TKILL, [0, sig, 0, 0], EINVAL),
            (TKILL, [u64::MAX, sig, 0, 0], EINVAL),
            (TGKILL, [u64::MAX, pid, sig, 0], EINVAL),
        ] {
            let ret = sys(nr, args);
            check!(ret == want, "{nr} {args:x?}: {ret:#x}");
        }
        let trusted = crate::user_ptr::set_trust_kernel_pointers(false);
        let bad = [
            sys(SIGQUEUEINFO, [pid, sig, 8, 0]),
            sys(SIGTIMEDWAIT, [8, 0, 0, 8]),
        ];
        crate::user_ptr::set_trust_kernel_pointers(trusted);
        check!(bad == [EFAULT; 2], "{bad:x?}");
        check!(signal::pending(me) == 0, "a refused one waits");
        Ok(())
    })
}

/// To another process a signal says who really sent it, and cannot pass for the
/// kernel's or `kill`'s. Another user's process is out of reach.
pub fn to_another() -> Result<(), String> {
    holding(|me| {
        let other = task::spawn_fork().map_err(String::from)?;
        signal::set_blocked(other, u64::MAX);
        let sig = u64::from(RT);
        let send = |code| {
            let said = info(code, 77);
            sys(SIGQUEUEINFO, [other as u64, sig, said.as_ptr() as u64, 0])
        };
        for code in [0, 1, signal::SI_KERNEL, signal::SI_TKILL] {
            check!(send(code) == EPERM, "code {code}");
        }
        check!(send(-1) == 0, "refused");
        let got = signal::take(other, bit(RT)).ok_or("it did not come")?.1;
        let uid = credentials::ids_of(me, credentials::Whose::User).real;
        check!(
            (got.code, got.pid, got.uid, got.addr) == (-1, signal::tgid_of(me), uid, 77),
            "{got:?}"
        );
        credentials::set(other, Cred::new(1001, 1001, 0, 0, 0));
        credentials::set(me, Cred::new(1000, 1000, 0, 0, 0));
        let ret = send(-1);
        check!(ret == EPERM, "another user's: {ret:#x}");
        check!(signal::pending(other) == 0, "it came");
        task::harness::finish(other, 0);
        Ok(())
    })
}

/// How many times the peer acted, and what it sends.
static ACTED: AtomicU32 = AtomicU32::new(0);
static SENDS: AtomicU64 = AtomicU64::new(0);

/// Plays another process while the waiter sleeps: sends once.
fn send_once() {
    if ACTED.fetch_add(1, Ordering::AcqRel) == 0 {
        let to = task::harness::nap_hook_owner();
        let sig = SENDS.load(Ordering::Acquire) as u8;
        let _ = signal::send_to_slot(task::KERNEL_TASK, to, sig, SigInfo::kernel());
    }
}

/// Wait for [`RT`] and `SIGCHLD`, five seconds at most, while `sig` is sent.
fn wait_while(sig: u8) -> Result<u8, NoSignal> {
    ACTED.store(0, Ordering::Release);
    SENDS.store(u64::from(sig), Ordering::Release);
    task::harness::set_nap_hook(Some(send_once));
    let end = monotonic_ns() + 5_000_000_000;
    let got = signal::wait_for(bit(RT) | bit(SIGCHLD), Some(end));
    task::harness::set_nap_hook(None);
    got.map(|(sig, _)| sig)
}

/// A wait ends with the signal it is for, blocked or not, ignored or not; with
/// another that is to be delivered; and when its time is over.
pub fn waits() -> Result<(), String> {
    holding(|me| {
        for blocked in [u64::MAX, bit(SIGUSR1)] {
            signal::set_blocked(me, blocked);
            for sig in [RT, SIGCHLD] {
                let got = wait_while(sig);
                check!(got == Ok(sig), "{sig}, mask {blocked:#x}: {got:?}");
            }
            check!(signal::pending(me) == 0, "{:#x}", signal::pending(me));
        }
        let handler = Disposition::Handler {
            handler: 0x40_1000,
            flags: 0,
            restorer: 0x40_2000,
            mask: 0,
        };
        signal::set_action(me, SIGUSR1, handler).map_err(|error| format!("{error:?}"))?;
        signal::set_blocked(me, !bit(SIGUSR1));
        let got = wait_while(SIGUSR1);
        check!(got == Err(NoSignal::Interrupted), "another: {got:?}");
        signal::set_blocked(me, u64::MAX);
        let start = monotonic_ns();
        let got = signal::wait_for(bit(RT), Some(start + 30_000_000)).map(|_| ());
        check!(got == Err(NoSignal::TimedOut), "nothing: {got:?}");
        check!(monotonic_ns() - start >= 25_000_000, "too early");
        Ok(())
    })
}

/// The same through Messenger.
pub fn service() -> Result<(), String> {
    let said = |error: wire::ClientError| format!("{error:?}");
    holding(|me| {
        published(|| {
            let client = wire::Client::try_connect(Direct).map_err(said)?;
            let (pid, sig, set) = (me as u32, u32::from(RT), bit(RT));
            let before = client.release(u64::MAX).map_err(said)?;
            check!(before == !signal::UNCATCHABLE, "held {before:#x}");
            check!(client.hold(set).map_err(said)? == 0, "nothing was held");
            client.send(pid, sig, 1).map_err(said)?;
            client.send_to_thread(pid, pid, sig, 2).map_err(said)?;
            check!(client.waiting().map_err(said)? == set, "it waits");
            for value in [2, 1] {
                let got = client.take(u64::MAX, 0).map_err(said)?;
                check!(
                    (got.signal, got.code, got.pid, got.value) == (sig, -1, pid, value),
                    "{got:?}"
                );
            }
            let codes = [
                code(client.take(set, 0)),
                code(client.take(set, 20)),
                code(client.take(set, 10_001)),
                code(client.send(0, sig, 0)),
                code(client.send(pid, 65, 0)),
                code(client.send(1023, sig, 0)),
                code(client.send_to_thread(pid, 1023, sig, 0)),
            ];
            check!(codes == [11, 110, 22, 22, 22, 3, 3], "{codes:?}");
            client.hold(u64::MAX).map_err(said)?;
            Ok(())
        })
    })
}

/// Thousands of them, to the process and to its thread, more than fit at times:
/// each that was accepted comes once, and nothing is kept in the end.
pub fn soak() -> Result<(), String> {
    holding(|me| {
        let (mut sent, mut taken, mut full) = (0u64, 0u64, 0u32);
        let mut state = 1u64;
        for round in 0..40_000u64 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let sig = 32 + (state >> 40) as u8 % 33;
            // More is sent than taken until it is full, then the other way.
            let sends = (state >> 50) % 10 < if round / 4_000 % 2 == 0 { 7 } else { 3 };
            if sends {
                let info = SigInfo::queued(round);
                let to = if state >> 60 & 1 == 0 {
                    signal::kill(me, me as i64, sig, info)
                } else {
                    signal::send_tid(me, me, sig, info)
                };
                match to {
                    Ok(()) => sent += 1,
                    Err(SignalError::Full) => full += 1,
                    Err(error) => return Err(format!("round {round}: {error:?}")),
                }
            } else if now(bit(sig)).is_some() {
                taken += 1;
            }
        }
        while now(u64::MAX).is_some() {
            taken += 1;
        }
        check!(sent == taken, "{sent} sent, {taken} taken");
        check!(full > 0, "it was never full");
        check!(signal::pending(me) == 0 && signal::queued(me) == 0, "left");
        Ok(())
    })
}
