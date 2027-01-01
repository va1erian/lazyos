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

/// Let thread `execer` do what `execve` does up to the new image, called `name`.
fn exec_as(execer: usize, name: &[u8]) -> Result<(), String> {
    task::harness::switch_current(execer);
    check!(task::dethread().is_ok(), "dethread refused");
    task::set_aspace(mem::new_user_table().ok_or("no table")?);
    call_it(execer, name);
    Ok(())
}

/// Process `pid` is the running program `name`, its one thread `tid`, with
/// `time` used.
fn goes_on(pid: usize, tid: usize, name: &str, time: &str) -> Result<(), String> {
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

/// What its user reads of process `pid`, which ended as the program `newer`.
fn zombie_of(pid: usize, session: &str) -> Result<(), String> {
    let (_, called, zombie) = stat_fields(&format!("/proc/{pid}/stat"))?;
    check!(
        called == "newer" && zombie[0] == "Z" && zombie[3] == session && zombie[11] == "543",
        "the zombie: {called} {zombie:?}"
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
    // The leader moved to a group and a session of its own after it made the
    // thread, whose slot did not hear of it.
    task::harness::set_group(execer, task::KERNEL_TASK, task::KERNEL_TASK);
    exec_as(execer, b"new")?;
    let (_, _, fields) = stat_fields("/proc/self/stat")?;
    check!(
        fields[2] == format!("{pid}") && fields[3] == fields[2],
        "the program left its process's group: {fields:?}"
    );
    check!(task::linuxstate::tgid() == pid, "the pid changed");
    goes_on(pid, execer, "new", "543")?;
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

    // It ends while the first program's thread is still in its slot: the exit
    // report counts nobody twice. The zombie is the last program's, not the
    // first one's.
    task::harness::switch_current(task::KERNEL_TASK);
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
    let seen = zombie_of(pid, &fields[3]);
    credentials::set(task::KERNEL_TASK, Cred::ROOT);
    seen?;
    reclaim_threads(&[second]);
    gone(pid)?;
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
