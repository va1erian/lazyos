//! What a parent hears of a child that stops, goes on or ends (`SIGCHLD`, `wait4`,
//! `waitid`, `WaitChild` of `os.lazy.process.v1`).

use core::sync::atomic::{AtomicU32, Ordering};

use super::queued::{holding, queue_to, sys};
use super::*;
use crate::ipc::credentials::{self, Cred};
use crate::task::signal::{bit, SA_NOCLDSTOP, SIGCHLD, SIGCONT, SIGKILL, SIGSTOP, SIGTSTP};
use crate::tests::vfs_client::{code, published, Direct};
use messenger_generated::os_lazy_process_v1 as wire;

const WAIT4: u64 = 61;
const SETPGID: u64 = 109;
const WAITID: u64 = 247;

const WNOHANG: u64 = 1;
const WSTOPPED: u64 = 2;
const WEXITED: u64 = 4;
const WCONTINUED: u64 = 8;
const WNOWAIT: u64 = 0x0100_0000;

const ESRCH: u64 = (-3i64) as u64;
const ECHILD: u64 = (-10i64) as u64;
const EACCES: u64 = (-13i64) as u64;
const EINVAL: u64 = (-22i64) as u64;

const CLD_EXITED: u32 = 1;
const CLD_KILLED: u32 = 2;
const CLD_STOPPED: u32 = 5;
const CLD_CONTINUED: u32 = 6;

/// A child of the current process, in user mode, that blocks no signal.
fn child() -> Result<usize, String> {
    let child = task::spawn_fork().map_err(|error| format!("fork: {error}"))?;
    signal::set_blocked(child, 0);
    Ok(child)
}

/// What the parent's `SIGCHLD` says, if one waits: code, pid and status.
fn told(parent: usize) -> Option<(i32, usize, u64)> {
    signal::take(parent, bit(SIGCHLD)).map(|(_, info)| (info.code, info.pid, info.addr))
}

/// `wait4(-1, WNOHANG | options)`: what it returns, and the status word.
fn wait4(options: u64) -> (u64, u32) {
    let mut status = 0u32;
    let at = &raw mut status as u64;
    (sys(WAIT4, [u64::MAX, at, options | WNOHANG, 0]), status)
}

/// `waitid(P_PID, pid, options)`: what it returns, and code, pid and status.
fn waitid(pid: usize, options: u64) -> (u64, [u32; 3]) {
    let mut info = [0u32; 32];
    let ret = sys(WAITID, [1, pid as u64, info.as_mut_ptr() as u64, options]);
    (ret, [info[2], info[4], info[6]])
}

fn stopped_word(sig: u8) -> u32 {
    u32::from(sig) << 8 | 0x7f
}

/// A child stops, goes on and ends: each time its parent gets a signal that says
/// so, and a wait that asks for it hears it once.
pub fn told_once() -> Result<(), String> {
    holding(|me| {
        let child = child()?;
        let pid = child as u64;
        for sig in [SIGSTOP, SIGTSTP] {
            send(child, sig)?;
            check!(told(me) == Some((5, child, u64::from(sig))), "{sig}: told");
            send(child, SIGTSTP)?;
            check!(told(me).is_none(), "{sig}: stopped twice");
            check!(wait4(0) == (0, 0), "{sig}: not asked for");
            check!(wait4(WCONTINUED) == (0, 0), "{sig}: not continued");
            for _ in 0..2 {
                let got = waitid(child, WSTOPPED | WNOWAIT);
                let want = [CLD_STOPPED, child as u32, u32::from(sig)];
                check!(got == (0, want), "{sig}: {got:?}");
            }
            check!(wait4(WSTOPPED) == (pid, stopped_word(sig)), "{sig}: wait4");
            check!(wait4(WSTOPPED) == (0, 0), "{sig}: again");
            send(child, SIGCONT)?;
            let cont = u64::from(SIGCONT);
            check!(told(me) == Some((6, child, cont)), "{sig}: on");
            check!(wait4(WSTOPPED) == (0, 0), "{sig}: still stopped");
            if sig == SIGSTOP {
                check!(wait4(WCONTINUED) == (pid, 0xffff), "on: wait4");
            } else {
                let got = waitid(child, WCONTINUED | WEXITED);
                let want = [CLD_CONTINUED, child as u32, u32::from(SIGCONT)];
                check!(got == (0, want), "on: {got:?}");
            }
            check!(wait4(WCONTINUED) == (0, 0), "{sig}: on again");
            send(child, SIGCONT)?;
            check!(told(me).is_none(), "it was not stopped");
        }
        // One it has not heard of is over with the child.
        send(child, SIGSTOP)?;
        send(child, SIGKILL)?;
        check!(told(me) == Some((5, child, 19)), "the first stays");
        let got = waitid(child, WSTOPPED);
        check!(got.0 == ECHILD, "a child that is gone: {got:?}");
        let got = waitid(child, WEXITED | WSTOPPED | WNOWAIT);
        check!(got == (0, [CLD_KILLED, child as u32, 9]), "{got:?}");
        check!(wait4(WSTOPPED) == (pid, 9), "its end");
        check!(wait4(WSTOPPED).0 == ECHILD, "no child left");
        Ok(())
    })
}

/// How a child ended is in the signal too, and who it was.
pub fn told_of_an_end() -> Result<(), String> {
    holding(|me| {
        credentials::set(me, Cred::new(1000, 1000, 0, 0, 0));
        for (signaled, want) in [(false, (1, 7)), (true, (3, 6))] {
            let child = child()?;
            if signaled {
                send(child, 6)?;
                task::harness::resume_delivery(child);
            } else {
                task::harness::finish(child, 7);
            }
            let (_, info) = signal::take(me, bit(SIGCHLD)).ok_or("no SIGCHLD")?;
            let got = (info.code, info.pid, info.uid, info.addr);
            check!(got == (want.0, child, 1000, want.1), "{got:?}");
            let mut info = [0u32; 32];
            let ret = sys(WAITID, [0, 0, info.as_mut_ptr() as u64, WEXITED]);
            let got = [info[0], info[2], info[4], info[5], info[6]];
            let want = [17, want.0 as u32, child as u32, 1000, want.1 as u32];
            check!(ret == 0 && got == want, "{ret:#x} {got:?}");
        }
        Ok(())
    })
}

/// `SA_NOCLDSTOP`: no signal for a stop, but the wait hears of it, and the end
/// is told.
pub fn unwanted_signal() -> Result<(), String> {
    holding(|me| {
        let quiet = Disposition::Handler {
            handler: 0x40_1000,
            flags: SA_NOCLDSTOP,
            restorer: 0x40_2000,
            mask: 0,
        };
        signal::set_action(me, SIGCHLD, quiet).map_err(|error| format!("{error:?}"))?;
        let child = child()?;
        for (sig, options) in [(SIGSTOP, WSTOPPED), (SIGCONT, WCONTINUED)] {
            send(child, sig)?;
            check!(told(me).is_none(), "{sig}: told");
            check!(wait4(options).0 == child as u64, "{sig}: wait4");
        }
        task::harness::finish(child, 0);
        check!(told(me) == Some((1, child, 0)), "its end");
        Ok(())
    })
}

/// A process with a thread inside the kernel is stopped once that thread has
/// stopped, or ended. `SIGCONT` before that is told as a stop, as on Linux.
pub fn with_its_last_thread() -> Result<(), String> {
    holding(|me| {
        let child = child()?;
        task::harness::switch_current(child);
        let thread = task::spawn_thread("thread", process::USER_STACK_TOP, 0, 0)
            .map_err(|error| format!("thread: {error}"));
        task::harness::switch_current(me);
        let thread = thread?;
        signal::set_blocked(thread, 0);
        let inside = |on| match on {
            true => task::harness::set_kernel_frame(thread).ok_or("no frame"),
            false => Ok(task::harness::set_frame_user_mode(thread, true)),
        };
        inside(true)?;
        send(child, SIGSTOP)?;
        check!(told(me).is_none(), "a thread runs");
        check!(wait4(WSTOPPED) == (0, 0), "a thread runs: wait4");
        send(child, SIGCONT)?;
        check!(told(me) == Some((5, child, 19)), "it was about to stop");
        check!(wait4(WSTOPPED) == (0, 0), "it did not stop");
        check!(wait4(WCONTINUED).0 == child as u64, "it went on");
        send(child, SIGTSTP)?;
        inside(false)?;
        task::harness::resume_delivery(thread);
        check!(told(me) == Some((5, child, 20)), "both have stopped");
        check!(wait4(WSTOPPED).1 == stopped_word(SIGTSTP), "both: wait4");
        send(child, SIGCONT)?;
        check!(told(me) == Some((6, child, 18)), "both go on");
        inside(true)?;
        send(child, SIGSTOP)?;
        check!(told(me).is_none(), "the thread runs again");
        task::harness::finish(thread, 0);
        check!(told(me) == Some((5, child, 19)), "the other has stopped");
        Ok(())
    })
}

/// A process that is being killed neither stops nor goes on, whatever it is sent
/// while its last thread is still inside the kernel: only its end is told.
pub fn not_while_it_dies() -> Result<(), String> {
    holding(|me| {
        for stops in [false, true] {
            let child = child()?;
            task::harness::switch_current(child);
            let thread = task::spawn_thread("thread", process::USER_STACK_TOP, 0, 0)
                .map_err(|error| format!("thread: {error}"));
            task::harness::switch_current(me);
            let thread = thread?;
            task::harness::set_kernel_frame(thread).ok_or("no frame")?;
            if stops {
                // It has stopped, but for the thread that the kill ends at once.
                task::harness::set_kernel_frame(child).ok_or("no frame")?;
                let parked = TaskState::Blocked {
                    wait: WaitKind::Signal,
                    deadline: None,
                };
                send(child, SIGSTOP)?;
                task::harness::set_state(child, parked);
                task::harness::set_frame_user_mode(thread, true);
            } else {
                send(child, SIGSTOP)?;
            }
            send(child, SIGKILL)?;
            send(child, SIGCONT)?;
            let options = WSTOPPED | WCONTINUED;
            check!(told(me).is_none(), "{stops}: told of a stop");
            check!(wait4(options) == (0, 0), "{stops}: a wait hears of it");
            for slot in [thread, child] {
                task::harness::finish(slot, 137);
            }
            check!(told(me) == Some((2, child, 9)), "{stops}: its end");
            check!(wait4(options) == (child as u64, 9), "{stops}: the wait");
        }
        Ok(())
    })
}

/// The same when the signal that ends it finds its last thread on the way to stop.
pub fn killed_before_it_stops() -> Result<(), String> {
    holding(|me| {
        let child = child()?;
        task::harness::switch_current(child);
        let thread = task::spawn_thread("thread", process::USER_STACK_TOP, 0, 0)
            .map_err(|error| format!("thread: {error}"));
        task::harness::switch_current(me);
        let thread = thread?;
        signal::set_blocked(thread, 0);
        task::harness::set_kernel_frame(thread).ok_or("no frame")?;
        send(child, SIGSTOP)?;
        send(child, signal::SIGTERM)?;
        check!(told(me).is_none(), "a thread runs");
        task::harness::set_frame_user_mode(thread, true);
        check!(task::harness::resume_delivery(thread), "it goes on");
        let end = told(me);
        check!(end == Some((2, child, 15)), "its end: {end:?}");
        check!(wait4(WSTOPPED) == (child as u64, 15), "the wait");
        Ok(())
    })
}

/// And when the same sweep that ends one thread stops the other.
pub fn killed_while_it_stops() -> Result<(), String> {
    holding(|me| {
        let child = child()?;
        task::harness::switch_current(child);
        let thread = task::spawn_thread("thread", process::USER_STACK_TOP, 0, 0)
            .map_err(|error| format!("thread: {error}"));
        task::harness::switch_current(me);
        let thread = thread?;
        let (first, last) = (child.min(thread), child.max(thread));
        for slot in [first, last] {
            signal::set_blocked(slot, 0);
            task::harness::set_kernel_frame(slot).ok_or("no frame")?;
        }
        send(child, SIGSTOP)?;
        signal::send_to_thread(task::KERNEL_TASK, first, signal::SIGTERM, SigInfo::kernel())
            .map_err(|error| format!("SIGTERM: {error:?}"))?;
        for slot in [first, last] {
            task::harness::set_frame_user_mode(slot, true);
        }
        task::harness::run_sweep();
        let end = told(me);
        check!(end == Some((2, child, 15)), "its end: {end:?}");
        check!(wait4(WSTOPPED) == (child as u64, 15), "the wait");
        Ok(())
    })
}

/// What happens while somebody is in the middle of changing credentials, which
/// the tick may interrupt, is told by the next one.
pub fn told_by_the_next_tick() -> Result<(), String> {
    holding(|me| {
        let child = child()?;
        for (sig, want) in [(SIGSTOP, (5, child, 19)), (SIGCONT, (6, child, 18))] {
            let sent = credentials::while_held(|| {
                signal::send_to_slot(task::KERNEL_TASK, child, sig, SigInfo::kernel())
            });
            sent.map_err(|error| format!("{sig}: {error:?}"))?;
            check!(told(me).is_none(), "{sig}: told too early");
            signal::finish_sweep(&[]);
            check!(told(me) == Some(want), "{sig}: lost");
        }
        Ok(())
    })
}

/// What the calls refuse.
pub fn refusals() -> Result<(), String> {
    holding(|me| {
        let child = child()?;
        let stranger = {
            task::harness::switch_current(child);
            let slot = self::child();
            task::harness::switch_current(me);
            slot?
        };
        let all = [0, 0, 0, WEXITED | WNOHANG];
        for (nr, args, want) in [
            (WAITID, [0, 0, 0, WNOHANG], EINVAL),
            (WAITID, [0, 0, 0, WEXITED | 0x10], EINVAL),
            (WAITID, [1, 0, 0, WEXITED], EINVAL),
            (WAITID, [1, u64::MAX, 0, WEXITED], EINVAL),
            (WAITID, [2, u64::MAX, 0, WEXITED], EINVAL),
            (WAITID, [9, 1, 0, WEXITED], EINVAL),
            (WAITID, [1, stranger as u64, 0, WEXITED], ECHILD),
            (WAITID, all, 0),
            (WAIT4, [i32::MIN as u32 as u64, 0, 0, 0], ESRCH),
            (WAIT4, [u64::MAX, 0, WNOHANG | WEXITED, 0], EINVAL),
            (WAIT4, [stranger as u64, 0, WSTOPPED, 0], ECHILD),
            (SETPGID, [stranger as u64, 0, 0, 0], ESRCH),
            (SETPGID, [child as u64, 0, 0, 0], 0),
        ] {
            let ret = sys(nr, args);
            check!(ret == want, "{nr} {args:x?}: {ret:#x}");
        }
        task::harness::switch_current(child);
        task::linuxstate::set_exe("/program");
        task::harness::switch_current(me);
        let ret = sys(SETPGID, [child as u64, 0, 0, 0]);
        check!(ret == EACCES, "a child with its own program: {ret:#x}");
        send(stranger, SIGSTOP)?;
        check!(wait4(WSTOPPED) == (0, 0), "a grandchild's stop");
        check!(told(me).is_none(), "a grandchild's stop is told");
        Ok(())
    })
}

static STEP: AtomicU32 = AtomicU32::new(0);
static CHILD: AtomicU32 = AtomicU32::new(0);

fn stop_the_child() {
    if STEP.fetch_add(1, Ordering::AcqRel) == 0 {
        let to = CHILD.load(Ordering::Acquire) as usize;
        let _ = signal::send_to_slot(task::KERNEL_TASK, to, SIGSTOP, SigInfo::kernel());
    }
}

/// The same through Messenger, and a wait that the child's stop ends.
pub fn service() -> Result<(), String> {
    let said = |error: wire::ClientError| format!("{error:?}");
    holding(|_| {
        published(|| {
            let client = wire::Client::try_connect(Direct).map_err(said)?;
            check!(code(client.wait_child(0, true, false, 0)) == 10, "none");
            let child = child()?;
            // It has no program, so nothing may run it while the parent waits.
            let asleep = TaskState::Blocked {
                wait: WaitKind::Terminal,
                deadline: None,
            };
            task::harness::set_state(child, asleep);
            let pid = child as u32;
            CHILD.store(pid, Ordering::Release);
            STEP.store(0, Ordering::Release);
            task::harness::set_nap_hook(Some(stop_the_child));
            let news = client.wait_child(pid, true, true, 5_000);
            task::harness::set_nap_hook(None);
            let news = news.map_err(said)?;
            let (stopped, on) = (wire::CHILD_CHANGE_STOPPED, wire::CHILD_CHANGE_CONTINUED);
            check!((news.change, news.value) == (stopped, 19), "{news:?}");
            let codes = [
                code(client.wait_child(pid, false, false, 0)),
                code(client.wait_child(pid, false, false, 20)),
                code(client.wait_child(pid, true, false, 10_001)),
                code(client.wait_child(1023, true, false, 0)),
            ];
            check!(codes == [11, 110, 22, 10], "{codes:?}");
            let news = client.wait_child(0, true, false, 0).map_err(said)?;
            check!((news.pid, news.change) == (pid, stopped), "{news:?}");
            send(child, SIGCONT)?;
            let news = client.wait_child(0, true, false, 0).map_err(said)?;
            check!((news.change, news.value) == (on, 18), "{news:?}");
            for (kill, want) in [(false, (wire::CHILD_CHANGE_EXITED, 3)), (true, (1, 9))] {
                let child = match kill {
                    true => self::child()?,
                    false => child,
                };
                match kill {
                    true => send(child, SIGKILL)?,
                    false => task::harness::finish(child, 3),
                }
                let news = client.wait_child(0, false, false, 0).map_err(said)?;
                let got = (news.pid, (news.change, news.value));
                check!(got == (child as u32, want), "{news:?}");
            }
            Ok(())
        })
    })
}

/// Children that are stopped, let go on, ended and collected in any order, many
/// thousand times: what the waits say is what happened last, and nothing is
/// left.
pub fn soak() -> Result<(), String> {
    #[derive(Clone, Copy, PartialEq)]
    enum News {
        None,
        Stopped,
        Continued,
    }
    holding(|me| {
        let mut kids = [(0usize, false, News::None); 6];
        for kid in &mut kids {
            kid.0 = child()?;
        }
        let mut state = 7u64;
        for round in 0..30_000u32 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let (slot, stopped, news) = &mut kids[(state >> 40) as usize % 6];
            let pid = *slot as u64;
            match (state >> 50) % 8 {
                0..=2 => {
                    send(*slot, SIGSTOP)?;
                    if !core::mem::replace(stopped, true) {
                        *news = News::Stopped;
                    }
                }
                3..=4 => {
                    send(*slot, SIGCONT)?;
                    if core::mem::take(stopped) {
                        *news = News::Continued;
                    }
                }
                5..=6 => {
                    let options = WSTOPPED | WCONTINUED | WNOHANG;
                    let (ret, got) = waitid(*slot, options);
                    let want = match core::mem::replace(news, News::None) {
                        News::None => [0; 3],
                        News::Stopped => [CLD_STOPPED, pid as u32, 19],
                        News::Continued => [CLD_CONTINUED, pid as u32, 18],
                    };
                    check!((ret, got) == (0, want), "round {round}: {ret:#x} {got:?}");
                }
                _ if state >> 60 == 0 => {
                    task::harness::finish(*slot, 3);
                    let got = waitid(*slot, WEXITED | WSTOPPED | WCONTINUED);
                    let want = [CLD_EXITED, pid as u32, 3];
                    check!(got == (0, want), "round {round}: end {got:?}");
                    (*slot, *stopped, *news) = (child()?, false, News::None);
                }
                _ => {}
            }
            let _ = told(me);
        }
        for (slot, ..) in kids {
            queue_to(slot, SIGKILL, 0)?;
            check!(waitid(slot, WEXITED).1[0] == CLD_KILLED, "{slot}");
        }
        check!(wait4(WSTOPPED).0 == ECHILD, "a child is left");
        Ok(())
    })
}
