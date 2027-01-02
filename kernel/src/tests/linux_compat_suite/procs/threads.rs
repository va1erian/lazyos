//! What a process's threads leave behind when they end, and many threads.

use super::*;
use crate::ipc::credentials::{self, Cred};

/// The time a process used stays its own when the thread that used it ends and
/// when its slot is taken back.
pub fn cpu_time_never_falls() -> Result<(), String> {
    let g = group(2)?;
    let (pid, a, b) = (g.leader, g.threads[0], g.threads[1]);
    for (slot, ticks) in [(pid, 3), (a, 50), (b, 700)] {
        task::harness::set_cpu_ticks(slot, ticks);
    }
    let time = || stat_fields(&format!("/proc/{pid}/stat")).map(|(_, _, f)| f[11].clone());
    check!(time()? == "753", "running: {}", time()?);
    task::harness::finish(b, 0);
    check!(time()? == "753", "a thread ended: {}", time()?);
    // Still in its slot, but no thread of the process any more.
    let status = format!("/proc/{pid}/status");
    let tasks = list(&format!("/proc/{pid}/task")).map_err(|e| format!("{e:#x}"))?;
    check!(
        row(&status, "Threads")? == "2" && !tasks.contains(&format!("{b}")),
        "a finished thread counts: {tasks:?}"
    );
    check!(
        read(&format!("/proc/{b}/stat")) == Err(ENOENT)
            && read(&format!("/proc/{pid}/task/{b}/stat")) == Err(ENOENT),
        "a finished thread has files"
    );
    reclaim_threads(&[b]);
    check!(task::harness::state(b).is_none(), "b is still there");
    check!(time()? == "753", "its slot was freed: {}", time()?);
    let (_, _, one) = stat_fields(&format!("/proc/{pid}/task/{a}/stat"))?;
    check!(one[11] == "50", "the thread's own: {}", one[11]);
    reclaim_threads(&[a]);
    check!(time()? == "753", "both are gone: {}", time()?);
    // Nor when the process itself ends and waits for its parent.
    task::harness::switch_current(task::KERNEL_TASK);
    task::harness::finish(pid, 0);
    check!(time()? == "753", "a zombie: {}", time()?);
    task::reap_child().ok_or("not reapable")?;
    Ok(())
}

/// Put `g` in its parent's group and session, as a fork of a program is (one of
/// the kernel's leads its own).
fn join_kernel_session(g: &Group) {
    let parent = task::KERNEL_TASK;
    let (pgid, sid) = (
        task::process::pgid_of(parent),
        task::process::sid_of(parent),
    );
    for slot in g.members() {
        task::harness::set_group(slot, pgid, sid);
    }
}

/// Let thread `execer` do what `execve` does up to the new image, called `name`.
pub(super) fn exec_as(execer: usize, name: &[u8]) -> Result<(), String> {
    task::harness::switch_current(execer);
    check!(task::dethread().is_ok(), "dethread refused");
    task::set_aspace(mem::new_user_table().ok_or("no table")?);
    call_it(execer, name);
    Ok(())
}

/// Process `pid` is the running program `name`, its one thread `tid`, with
/// `time` used.
pub(super) fn goes_on(pid: usize, tid: usize, name: &str, time: &str) -> Result<(), String> {
    for path in ["/proc/self", &format!("/proc/{pid}")] {
        let (shown, called, fields) = stat_fields(&format!("{path}/stat"))?;
        check!(
            shown == pid && called == name && fields[0] == "R" && fields[17] == "1",
            "{path}: {shown} {called} {fields:?}"
        );
        check!(fields[11] == time, "{path}: time {}", fields[11]);
        let tasks = list(&format!("{path}/task")).map_err(|e| format!("{e:#x}"))?;
        check!(tasks == [format!("{tid}")], "{path}/task: {tasks:?}");
    }
    Ok(())
}

/// What its user reads of process `pid`, which ended as the program `newer`, at
/// nice 7 and leading its own session.
fn zombie_of(pid: usize) -> Result<(), String> {
    let (_, called, zombie) = stat_fields(&format!("/proc/{pid}/stat"))?;
    let own = format!("{pid}");
    check!(
        called == "newer" && zombie[0] == "Z" && zombie[2] == own && zombie[3] == own,
        "the zombie: {called} {zombie:?}"
    );
    check!(
        zombie[11] == "543" && zombie[16] == "7",
        "the zombie's time and nice value: {zombie:?}"
    );
    check!(
        row(&format!("/proc/{pid}/status"), "Uid")? == "1000\t1000\t1000\t1000",
        "the zombie's ids"
    );
    Ok(())
}

/// A thread's `execve` ends the others, the leader too, and goes on under its
/// pid: the process is then the program that runs, not the dead leader, until
/// that ends too, and the ended threads are not processes of their own.
pub fn exec_from_a_thread() -> Result<(), String> {
    let g = group(2)?;
    let (pid, execer, sibling) = (g.leader, g.threads[0], g.threads[1]);
    for (slot, ticks) in [(pid, 3), (execer, 40), (sibling, 500)] {
        task::harness::set_cpu_ticks(slot, ticks);
    }
    call_it(pid, b"old");
    join_kernel_session(&g);
    exec_as(execer, b"new")?;
    check!(task::linuxstate::tgid() == pid, "the pid changed");
    goes_on(pid, execer, "new", "543")?;
    // The clock of the thread that the pid names is the one that runs.
    let clock = |id: u64| {
        let mut out = [0u64; 2];
        (sys(228, &[id, out.as_mut_ptr() as u64]), out)
    };
    let named = u64::from(!(pid as u32) << 3 | 6);
    check!(
        clock(named) == clock(3) && clock(3) == (0, [0, 400_000_000]),
        "the thread's clock: {:?}, {:?}",
        clock(named),
        clock(3)
    );
    let hidden = || -> Result<(), String> {
        let listed = list("/proc").map_err(|e| format!("{e:#x}"))?;
        for tid in [execer, sibling] {
            check!(
                !listed.contains(&format!("{tid}"))
                    && read(&format!("/proc/{tid}/stat")) == Err(ENOENT),
                "thread {tid} is a process"
            );
        }
        Ok(())
    };
    hidden()?;
    reclaim_threads(&[sibling]);
    task::harness::switch_current(execer);
    hidden()?;
    goes_on(pid, execer, "new", "543")?;

    // What the program does to itself shows, and holds for a signal to the pid.
    check!(sys(112, &[]) as i64 > 0, "setsid");
    let (_, _, fields) = stat_fields("/proc/self/stat")?;
    check!(
        fields[3] == format!("{}", sys(124, &[0])) && fields[2] == format!("{}", sys(111, &[])),
        "group and session: {fields:?}"
    );
    check!(sys(105, &[1000]) == 0, "setuid");
    check!(
        row("/proc/self/status", "Uid")? == "1000\t1000\t1000\t1000",
        "the new ids"
    );
    check!(
        crate::ipc::credentials::of(pid).uid == 1000,
        "the leader kept the old ids"
    );

    // Another thread of the new program does the same.
    let second = thread()?;
    exec_as(second, b"newer")?;
    goes_on(pid, second, "newer", "543")?;
    // `struct sched_attr`: its size, `SCHED_OTHER`, no flags, nice 7.
    let mut attr = [0u32; 12];
    (attr[0], attr[4]) = (48, 7);
    check!(
        sys(314, &[0, attr.as_ptr() as u64, 0]) == 0,
        "sched_setattr"
    );

    // It ends while the first program's thread is still in its slot: the exit
    // report counts nobody twice. The zombie is the last program's, not the
    // first one's.
    task::harness::switch_current(task::KERNEL_TASK);
    // Earlier tests' exits may fill the table.
    task::procexit::reset_for_test();
    let report = crate::tests::forensics_suite::captured(|| {
        task::harness::finish(second, 0);
        task::procexit::report();
    });
    check!(
        report.contains("cpu_ms=5430 "),
        "the exit report: {report:?}"
    );
    let as_user = |uid| credentials::set(task::KERNEL_TASK, Cred::new(uid, uid, 0, 0, 0));
    as_user(1000);
    let seen = zombie_of(pid);
    credentials::set(task::KERNEL_TASK, Cred::ROOT);
    seen?;
    reclaim_threads(&[second]);
    gone(pid)?;
    fresh()
}

/// A process's group, session and terminal are its threads' too, whichever of
/// them changes it, and an `execve` from any thread keeps them.
pub fn group_is_the_process() -> Result<(), String> {
    let g = group(2)?;
    let (pid, worker, sibling) = (g.leader, g.threads[0], g.threads[1]);
    join_kernel_session(&g);
    let all = |what: &str| -> Result<(), String> {
        for slot in [pid, worker, sibling] {
            let found = (task::process::pgid_of(slot), task::process::sid_of(slot));
            check!(found == (pid, pid), "{what}: {slot} is in {found:?}");
        }
        Ok(())
    };
    task::harness::switch_current(worker);
    let pty = crate::tty::pty::Pty::open_master((0, 0)).ok_or("no pty")?;
    task::linuxstate::set_ctty(Some(pty));
    task::harness::switch_current(sibling);
    check!(
        task::linuxstate::ctty().is_some(),
        "a thread has no terminal"
    );
    task::harness::switch_current(worker);
    check!(sys(112, &[]) == pid as u64, "setsid from a thread");
    all("setsid")?;
    for slot in [pid, worker, sibling] {
        task::harness::switch_current(slot);
        check!(
            task::linuxstate::ctty().is_none(),
            "{slot} kept the old session's terminal"
        );
        check!(sys(112, &[]) == EPERM, "{slot}: setsid as a leader");
    }
    // A thread's number is no process.
    task::harness::switch_current(pid);
    check!(
        sys(109, &[worker as u64, 0]) == EINVAL,
        "setpgid of a thread"
    );
    exec_as(worker, b"daemon")?;
    let (_, _, fields) = stat_fields("/proc/self/stat")?;
    let own = format!("{pid}");
    check!(
        fields[2] == own && fields[3] == own,
        "execve left the session: {fields:?}"
    );
    check!(task::linuxstate::ctty().is_none(), "the terminal came back");
    // The parent moves another one, whose leader has ended, by its number.
    let g = group(1)?;
    join_kernel_session(&g);
    exec_as(g.threads[0], b"moved")?;
    task::harness::switch_current(task::KERNEL_TASK);
    task::process::setpgid(task::KERNEL_TASK, g.leader as i64, 0)
        .map_err(|e| format!("setpgid of a child: {e:?}"))?;
    check!(
        task::process::pgid_of(g.threads[0]) == g.leader,
        "the running thread did not move"
    );
    fresh()
}

/// A signal to a group, and a terminal's, is one signal to each process: one
/// thread of it is woken to handle it, whatever state the leader is in.
pub fn group_signal_is_one() -> Result<(), String> {
    use task::signal::{self, SigInfo, SIGUSR1};
    let handler = signal::Disposition::Handler {
        handler: 0x0040_0100,
        flags: 0,
        restorer: 0x0040_0200,
        mask: 0,
    };
    for (led, terminal) in [(true, false), (true, true), (false, false), (false, true)] {
        let g = group(3)?;
        signal::set_action(g.leader, SIGUSR1, handler).map_err(|e| format!("{e:?}"))?;
        // Not the leader's number: here that is 1, and `kill(-1)` is everyone.
        let number = g.threads[0];
        for slot in g.members() {
            task::harness::set_group(slot, number, number);
        }
        if !led {
            task::harness::finish(g.leader, 0);
        }
        let queue = task::wait::WaitQueue::new(WaitKind::Poll);
        let parked = &g.members()[usize::from(!led)..];
        for &slot in parked {
            queue.park(slot, None);
        }
        task::harness::switch_current(task::KERNEL_TASK);
        let sent = if terminal {
            signal::kill_terminal_group(number, number, SIGUSR1)
        } else {
            let group = -(number as i64);
            signal::kill(task::KERNEL_TASK, group, SIGUSR1, SigInfo::kernel())
        };
        check!(sent.is_ok(), "led {led}, terminal {terminal}: {sent:?}");
        let woken = parked
            .iter()
            .filter(|&&slot| task::harness::state(slot) == Some(TaskState::Runnable))
            .count();
        check!(woken == 1, "led {led}, terminal {terminal}: {woken} woken");
        fresh()?;
    }
    Ok(())
}

/// A thread with lower ids than its leader's may signal its own process, by
/// any name for it, and nobody else of the leader's user.
pub fn lowered_thread_signals_its_own() -> Result<(), String> {
    use task::signal::{self, SigInfo, SignalError};
    let g = group(1)?;
    let worker = g.threads[0];
    task::harness::switch_current(task::KERNEL_TASK);
    let other = task::spawn_fork().map_err(to_string)?;
    for slot in [g.leader, worker, other] {
        task::harness::set_group(slot, worker, worker);
    }
    credentials::set(worker, Cred::new(1000, 1000, 0, 0, 0));
    let send = |to: usize, sign: i64| {
        signal::kill(
            worker,
            to as i64 * sign,
            signal::SIGCHLD,
            SigInfo::user(worker, 0),
        )
    };
    check!(send(g.leader, 1).is_ok(), "its own pid");
    check!(send(0, 1).is_ok(), "its group");
    check!(send(worker, -1).is_ok(), "its group by number");
    check!(
        send(other, 1) == Err(SignalError::NotPermitted),
        "another process of the leader's user"
    );
    fresh()
}

/// A stamp the running thread puts on itself, as a native program does, is the
/// finished leader's too: a signal to the pid is judged by that one.
pub fn stamps_reach_the_leader() -> Result<(), String> {
    let g = group(1)?;
    exec_as(g.threads[0], b"service")?;
    let me = task::current();
    credentials::transition(me, me, Cred::new(1000, 1000, 0, 0, 0))
        .map_err(|e| format!("stamp: {e:?}"))?;
    check!(
        credentials::of(g.leader).uid == 1000,
        "the leader kept root's ids"
    );
    // One meant for the pid is the running thread's.
    fresh()?;
    let g = group(1)?;
    exec_as(g.threads[0], b"service")?;
    task::harness::switch_current(task::KERNEL_TASK);
    credentials::transition(task::KERNEL_TASK, g.leader, Cred::new(1000, 1000, 0, 0, 0))
        .map_err(|e| format!("stamp by pid: {e:?}"))?;
    for slot in [g.leader, g.threads[0]] {
        check!(credentials::of(slot).uid == 1000, "{slot} kept root's ids");
    }
    // While its `execve` is under way it may have a narrower label already; a
    // stamp on the pid cannot give it the leader's again.
    fresh()?;
    let g = group(1)?;
    let labelled = |label| Cred::new(1000, 1000, 0, label, 0);
    task::harness::switch_current(g.threads[0]);
    check!(task::dethread().is_ok(), "dethread refused");
    credentials::set(g.leader, labelled(1));
    credentials::set(g.threads[0], labelled(2));
    let wider = credentials::transition(task::KERNEL_TASK, g.leader, labelled(1));
    check!(
        wider == Err(credentials::TransitionError::LabelLocked)
            && credentials::of(g.threads[0]).label_id == 2,
        "the wider label came back: {wider:?}"
    );
    fresh()
}

/// A native program started by a thread's `execve` runs as a child while the
/// thread waits under the pid: the process lives, whatever its leader is.
pub fn native_exec_from_a_thread() -> Result<(), String> {
    let g = group(1)?;
    let (pid, execer) = (g.leader, g.threads[0]);
    task::harness::switch_current(execer);
    let elf = service_suite::minimal_elf();
    process::linux::native::launch(fhs::bin::TOP, &elf, &["top"])
        .map_err(|errno| format!("launch: {errno:#x}"))?;
    check!(
        task::harness::state(pid) == Some(TaskState::Done),
        "the leader runs on"
    );
    let status = format!("/proc/{pid}/status");
    check!(
        row(&status, "State")? == "R (running)" && row(&status, "Threads")? == "1",
        "{:?}",
        text(&status)
    );
    fresh()
}

/// More threads than one answer holds.
pub fn pages() -> Result<(), String> {
    let g = group(300)?;
    let pid = g.leader;
    task::harness::switch_current(task::KERNEL_TASK);
    let mut want = g.members();
    want.sort();
    with_client(|client| {
        let (mut all, mut after, mut rounds) = (Vec::new(), 0, 0);
        loop {
            let page = client.list_threads(pid as u32, after).map_err(said)?;
            let Some(&last) = page.last() else { break };
            check!(page.len() <= 256, "a page of {}", page.len());
            all.extend(page.iter().map(|&tid| tid as usize));
            after = last;
            rounds += 1;
        }
        check!(rounds == 2 && all == want, "{rounds} pages, {}", all.len());
        let listed = list(&format!("/proc/{pid}/task")).map_err(|e| format!("{e:#x}"))?;
        check!(listed.len() == want.len(), "{} listed", listed.len());
        check!(
            row(&format!("/proc/{pid}/status"), "Threads")? == "301",
            "Threads"
        );
        Ok(())
    })?;
    teardown(&g)
}
