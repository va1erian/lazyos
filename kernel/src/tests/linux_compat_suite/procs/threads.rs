//! What a process's threads leave behind when they end, and many threads.

use super::*;

/// The time a process used stays its own when the thread that used it ends and
/// when its slot is taken back.
pub fn cpu_time_never_falls() -> Result<(), String> {
    task::cpustat::reset_for_test();
    let g = group(2)?;
    let (pid, a, b) = (g.leader, g.threads[0], g.threads[1]);
    for (slot, ticks) in [(pid, 3), (a, 50), (b, 700)] {
        task::harness::set_cpu_ticks(slot, ticks);
    }
    let time = || stat_fields(&format!("/proc/{pid}/stat")).map(|(_, _, f)| f[11].clone());
    check!(time()? == "753", "running: {}", time()?);
    task::harness::finish(b, 0);
    check!(time()? == "753", "a thread ended: {}", time()?);
    reclaim_threads(&[b]);
    check!(task::harness::state(b).is_none(), "b is still there");
    check!(time()? == "753", "its slot was freed: {}", time()?);
    let (_, _, one) = stat_fields(&format!("/proc/{pid}/task/{a}/stat"))?;
    check!(one[11] == "50", "the thread's own: {}", one[11]);
    reclaim_threads(&[a]);
    check!(time()? == "753", "both are gone: {}", time()?);
    teardown(&g)?;
    task::cpustat::reset_for_test();
    Ok(())
}

/// A thread's `execve` ends the others, the leader too, and goes on under its
/// pid: the process is then the program that runs, not the dead leader.
pub fn exec_from_a_thread() -> Result<(), String> {
    let g = group(2)?;
    let (pid, execer) = (g.leader, g.threads[0]);
    call_it(pid, b"old");
    task::harness::switch_current(execer);
    check!(task::dethread().is_ok(), "dethread refused");
    let table = mem::new_user_table().ok_or("no table")?;
    task::set_aspace(table);
    call_it(execer, b"new");
    check!(task::linuxstate::tgid() == pid, "the pid changed");
    for path in ["/proc/self", &format!("/proc/{pid}")] {
        check!(text(&format!("{path}/comm"))? == "new\n", "{path}: comm");
        let status = format!("{path}/status");
        for (key, want) in [
            ("State", String::from("R (running)")),
            ("Pid", format!("{pid}")),
            ("Threads", String::from("1")),
        ] {
            let got = row(&status, key)?;
            check!(got == want, "{path}: {key} is {got:?}");
        }
        let tasks = list(&format!("{path}/task")).map_err(|e| format!("{e:#x}"))?;
        check!(tasks == [format!("{execer}")], "{path}/task: {tasks:?}");
    }
    task::harness::switch_current(task::KERNEL_TASK);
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
