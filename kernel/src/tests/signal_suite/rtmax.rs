//! Signal 64 (`SIGRTMAX`), the highest number a signal set holds: sent,
//! blocked, pending, delivered, fatal by default and waited for like any
//! other. `kill(pid, 64)` used to shift a mask by 64 and panic the kernel
//! (LTP `sigrelse01`). The soak drives all 64 signals.

use super::sweep_space::{cleanup, in_space, sweep_with_active, victim, Victim, STACK_TOP};
use super::*;
use crate::process::linux::abi;
use crate::task::signal::SIGCONT;

const RTMAX: u8 = 64;
const KILL: u64 = 62;
const RT_SIGPENDING: u64 = 127;
const TKILL: u64 = 200;
const TGKILL: u64 = 234;
const EINVAL: u64 = (-22i64) as u64;

const HANDLER: u64 = 0x0040_1000;
const RESTORER: u64 = 0x0040_2000;
const PREEMPTED_PC: u64 = 0x0040_0500;
const USER_SP: u64 = STACK_TOP - 0x100;

fn sys(nr: u64, args: [u64; 3]) -> u64 {
    process::linux::dispatch_for_test(nr, args[0], args[1], args[2])
}

/// Catch `sig` in `slot`'s process, everything blocked while it runs.
fn catch(slot: usize, sig: u8) -> Result<(), String> {
    let action = Disposition::Handler {
        handler: HANDLER,
        flags: 0,
        restorer: RESTORER,
        mask: u64::MAX,
    };
    signal::set_action(slot, sig, action).map_err(|error| format!("catch {sig}: {error:?}"))
}

/// A Linux child parked inside a syscall.
fn parked() -> Result<usize, String> {
    let slot = task::spawn_fork().map_err(|error| format!("spawn: {error}"))?;
    task::harness::set_kind(slot, task::Kind::Linux);
    task::harness::set_kernel_frame(slot).ok_or("the child has no frame")?;
    Ok(slot)
}

/// End the parked child `slot` and collect it.
fn collect(slot: usize) -> Result<(), String> {
    task::harness::finish(slot, 0);
    check!(task::reap_child().is_some(), "child was not reapable");
    task::harness::reset();
    signal::harness::reset();
    Ok(())
}

/// A task preempted in user mode with a stack page and nothing pending.
fn preempted() -> Result<Victim, String> {
    let v = victim(USER_SP)?;
    // `victim` leaves a `SIGUSR1` pending; ignoring it on a wake check drops it.
    signal::set_action(v.slot, signal::SIGUSR1, Disposition::Ignore)
        .map_err(|error| format!("set_action: {error:?}"))?;
    check!(
        !signal::suspend_wake_ready(v.slot) && signal::pending(v.slot) == 0,
        "SIGUSR1 stayed pending"
    );
    Ok(v)
}

/// One tick must enter `v`'s handler for `sig`, blocking all it can. Returns
/// from it as `rt_sigreturn` does, with the mask the frame holds.
fn deliver_and_return(v: &Victim, sig: u8) -> Result<u64, String> {
    sweep_with_active(v);
    let regs = task::harness::frame_regs(v.slot).ok_or("the task vanished")?;
    check!(
        regs.pc() == HANDLER && regs.arg(0) == u64::from(sig),
        "signal {sig}: resumes at {:#x} with argument {}",
        regs.pc(),
        regs.arg(0)
    );
    check!(
        signal::blocked(v.slot) == !signal::UNCATCHABLE
            && signal::pending(v.slot) & signal::bit(sig) == 0,
        "signal {sig}: handler runs with mask {:#x}, pending {:#x}",
        signal::blocked(v.slot),
        signal::pending(v.slot)
    );
    let frame = regs.sp() + abi::SIGRETURN_SP_OFFSET;
    let (_, mask) = in_space(v, || signal::harden::parse_frame(frame)).ok_or("no frame")?;
    task::harness::set_user_frame(v.slot, PREEMPTED_PC, v.sp);
    signal::set_blocked(v.slot, mask);
    Ok(mask)
}

/// `kill`, `tkill` and `tgkill` queue signal 64; blocked, it stays pending,
/// `rt_sigpending` reports it and it ends no wait; unblocked, it does.
pub fn rtmax_sent_blocked_and_pending() -> Result<(), String> {
    fresh()?;
    let child = parked()?;
    let aspace = task::harness::aspace(child).ok_or("no table")?;
    let (pid, sig, bit) = (child as u64, u64::from(RTMAX), signal::bit(RTMAX));
    signal::set_blocked(child, bit);
    check!(
        signal::timer_gate(aspace, child, 0, false) == signal::TimerGate::Ignored,
        "a timer may send signal 0"
    );
    for (nr, args) in [
        (KILL, [pid, sig, 0]),
        (TKILL, [pid, sig, 0]),
        (TGKILL, [signal::tgid_of(child) as u64, pid, sig]),
    ] {
        let ret = sys(nr, args);
        check!(ret == 0, "syscall {nr} with signal 64 returned {ret:#x}");
        check!(
            signal::pending(child) == bit,
            "syscall {nr}: pending {:#x}",
            signal::pending(child)
        );
    }
    check!(
        signal::timer_gate(aspace, child, RTMAX, true) == signal::TimerGate::Pending,
        "a timer does not see signal 64 pending"
    );

    task::harness::switch_current(child);
    let mut set = 0u64;
    let ret = sys(RT_SIGPENDING, [core::ptr::addr_of_mut!(set) as u64, 8, 0]);
    task::harness::switch_current(task::KERNEL_TASK);
    check!(
        ret == 0 && set == 1 << 63,
        "rt_sigpending gave {set:#x} ({ret:#x})"
    );
    check!(
        !signal::wait_interrupted(child),
        "blocked signal 64 ended a wait"
    );
    signal::set_blocked(child, 0);
    check!(
        signal::wait_interrupted(child),
        "signal 64 did not end a wait"
    );
    collect(child)
}

/// Signal 0 probes and queues nothing; 65 and up are `EINVAL`, also where the
/// low byte alone would name a signal (256 + 9 is not `SIGKILL`).
pub fn signal_number_range() -> Result<(), String> {
    fresh()?;
    let child = parked()?;
    let pid = child as u64;
    let tgid = signal::tgid_of(child) as u64;
    let send_all = |sig: u64| {
        [
            sys(KILL, [pid, sig, 0]),
            sys(TKILL, [pid, sig, 0]),
            sys(TGKILL, [tgid, pid, sig]),
        ]
    };
    check!(send_all(0) == [0; 3], "the probe gave {:x?}", send_all(0));
    for sig in [65, 66, 128, 255, 256, 256 + 9, 256 + 64, u64::MAX] {
        let ret = send_all(sig);
        check!(ret == [EINVAL; 3], "signal {sig} gave {ret:x?}");
    }
    check!(
        signal::pending(child) == 0 && !signal::killed(child),
        "a probe or a bad number queued {:#x}",
        signal::pending(child)
    );
    for sig in [0, 65] {
        check!(
            signal::set_action(child, sig, Disposition::Ignore).is_err(),
            "signal {sig} took an action"
        );
    }
    collect(child)
}

/// A caught signal 64 enters its handler with 64 as the argument, blocked
/// while it runs, and the frame restores a mask that itself holds bit 63.
pub fn rtmax_runs_its_handler() -> Result<(), String> {
    fresh()?;
    let v = preempted()?;
    catch(v.slot, RTMAX)?;
    signal::set_blocked(v.slot, signal::bit(signal::SIGUSR2));
    send(v.slot, RTMAX)?;
    let mask = deliver_and_return(&v, RTMAX)?;
    check!(
        mask == signal::bit(signal::SIGUSR2),
        "restored mask {mask:#x}"
    );

    // The other way round: signal 64 is what the interrupted code blocks.
    catch(v.slot, signal::SIGUSR2)?;
    signal::set_blocked(v.slot, signal::bit(RTMAX));
    send(v.slot, RTMAX)?;
    send(v.slot, signal::SIGUSR2)?;
    let mask = deliver_and_return(&v, signal::SIGUSR2)?;
    check!(mask == signal::bit(RTMAX), "restored mask {mask:#x}");
    check!(
        signal::pending(v.slot) == signal::bit(RTMAX),
        "pending {:#x}",
        signal::pending(v.slot)
    );
    cleanup(&[v])?;
    task::harness::reset();
    signal::harness::reset();
    Ok(())
}

/// Uncaught, signal 64 ends the process with status 128 + 64.
pub fn rtmax_default_ends() -> Result<(), String> {
    fresh()?;
    let v = preempted()?;
    send(v.slot, RTMAX)?;
    check!(
        signal::native_fatal_pending(v.slot) == Some(RTMAX),
        "signal 64 is not fatal at a native syscall's return"
    );
    sweep_with_active(&v);
    check!(
        task::harness::state(v.slot) == Some(TaskState::Done),
        "signal 64 left the task {:?}",
        task::harness::state(v.slot)
    );
    let reaped = task::reap_child();
    check!(reaped == Some((v.slot, 128 + 64)), "reaped {reaped:?}");
    task::harness::reset();
    signal::harness::reset();
    Ok(())
}

/// `rt_sigsuspend` (and `ppoll`'s mask) can wait for signal 64: it is held
/// back until the temporary mask lets it through, and the old mask returns.
pub fn rtmax_ends_a_suspend() -> Result<(), String> {
    fresh()?;
    let me = task::current();
    catch(me, RTMAX)?;
    signal::set_blocked(me, signal::bit(RTMAX));
    send(me, RTMAX)?;
    signal::suspend_begin(me, signal::bit(RTMAX));
    check!(
        !signal::suspend_wake_ready(me),
        "signal 64 ended a suspend that blocks it"
    );
    signal::suspend_end(me);
    signal::suspend_begin(me, !signal::bit(RTMAX));
    check!(
        signal::suspend_wake_ready(me),
        "signal 64 did not end the suspend that waits for it"
    );
    signal::suspend_end(me);
    check!(
        signal::blocked(me) == signal::bit(RTMAX),
        "the mask came back as {:#x}",
        signal::blocked(me)
    );
    signal::set_blocked(me, 0);
    signal::harness::reset();
    Ok(())
}

/// Soak: generations of a task that takes all 64 signals. The catchable ones
/// are raised while blocked, to the process and to the thread in turn, and
/// then delivered one a tick, lowest first; `SIGSTOP` and `SIGKILL` act at
/// once. Nothing is lost, doubled or leaked.
pub fn soak_every_signal() -> Result<(), String> {
    const ROUNDS: u32 = 100;
    fresh()?;
    let me = task::current();
    let mut baseline = None;
    for round in 0..ROUNDS {
        let v = preempted()?;
        let caught =
            || (1..signal::NSIG as u8).filter(|&sig| signal::bit(sig) & signal::UNCATCHABLE == 0);
        for sig in caught() {
            catch(v.slot, sig)?;
        }
        signal::set_blocked(v.slot, u64::MAX);
        // First, because `SIGCONT` discards pending stops and vice versa.
        send(v.slot, signal::SIGSTOP)?;
        check!(
            task::harness::state(v.slot) != Some(TaskState::Runnable),
            "round {round}: SIGSTOP did not stop the task"
        );
        for sig in caught() {
            if (round + u32::from(sig)) % 2 == 0 {
                send(v.slot, sig)?;
            } else {
                signal::send_tid(me, v.slot, sig, SigInfo::user(me, signal::SI_TKILL))
                    .map_err(|error| format!("round {round}: tkill {sig}: {error:?}"))?;
            }
        }
        check!(
            signal::pending(v.slot) == !signal::UNCATCHABLE & !signal::bit(SIGCONT)
                && task::harness::state(v.slot) == Some(TaskState::Runnable),
            "round {round}: pending {:#x}, state {:?}",
            signal::pending(v.slot),
            task::harness::state(v.slot)
        );
        signal::set_blocked(v.slot, 0);
        // The stops sent after it took `SIGCONT` back: that comes last, alone.
        for sig in caught()
            .filter(|&sig| sig != SIGCONT)
            .chain(core::iter::once(SIGCONT))
        {
            if sig == SIGCONT {
                send(v.slot, sig)?;
            }
            let mask = deliver_and_return(&v, sig).map_err(|e| format!("round {round}: {e}"))?;
            check!(mask == 0, "round {round}: {sig} restored {mask:#x}");
        }
        check!(
            signal::pending(v.slot) == 0,
            "round {round}: {:#x} left pending",
            signal::pending(v.slot)
        );
        send(v.slot, signal::SIGKILL)?;
        let reaped = task::reap_child();
        check!(
            reaped == Some((v.slot, 128 + 9)),
            "round {round}: reaped {reaped:?}"
        );
        let left = (mem::frame_stats().free, signal::harness::registry_len());
        let first = *baseline.get_or_insert(left);
        check!(
            left == first,
            "round {round}: free frames and registry entries {left:?}, first {first:?}"
        );
    }
    task::harness::reset();
    signal::harness::reset();
    Ok(())
}
