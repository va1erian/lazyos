//! Processes and threads come and go while their files are read.

use super::*;

/// Thousands of reads while the pids are used again and again: an answer is
/// always about what is there now, and nothing is left behind.
pub fn soak() -> Result<(), String> {
    const ROUNDS: usize = 400;
    fresh()?;
    let live = || task::process::process_list().len();
    let (slots, frames) = (live(), crate::mem::frame_stats().live());
    with_client(|client| {
        for round in 0..ROUNDS {
            let g: Group = group_kept(round % 3)?;
            let pid = g.leader;
            let called = format!("r{round}");
            call_it(pid, called.as_bytes());
            task::harness::switch_current(task::KERNEL_TASK);
            let threads = format!("{}", g.threads.len() + 1);
            check!(
                row(&format!("/proc/{pid}/status"), "Threads")? == threads,
                "round {round}: threads"
            );
            check!(
                text(&format!("/proc/{pid}/comm"))? == format!("{called}\n"),
                "round {round}: an old name"
            );
            let info = client.describe(pid as u32).map_err(said)?;
            check!(info.name == called, "round {round}: {info:?}");
            let tasks = list(&format!("/proc/{pid}/task")).map_err(|e| format!("{e:#x}"))?;
            check!(tasks.len() == g.threads.len() + 1, "round {round}: task/");
            // Held open across the end: what was read stays what it was.
            let name = cpath(&format!("/proc/{pid}/stat"));
            let fd = sys(2, &[name.as_ptr() as u64, 0, 0]);
            check!((fd as i64) >= 0, "round {round}: open {fd:#x}");
            end(&g)?;
            let mut buf = [0u8; 16];
            let n = sys(0, &[fd, buf.as_mut_ptr() as u64, 16]);
            check!(n == 16, "round {round}: read {n:#x}");
            sys(3, &[fd]);
            check!(
                read(&format!("/proc/{pid}/stat")) == Err(ENOENT)
                    && code(client.describe(pid as u32)) == 3,
                "round {round}: still there"
            );
        }
        Ok(())
    })?;
    check!(
        live() == slots && crate::mem::frame_stats().live() <= frames,
        "{} slots and {} frames became {} and {}",
        slots,
        frames,
        live(),
        crate::mem::frame_stats().live()
    );
    Ok(())
}

/// A process with `n` threads, made without resetting the harness.
fn group_kept(n: usize) -> Result<Group, String> {
    let leader = task::spawn_fork().map_err(to_string)?;
    let table = task::harness::aspace(leader).ok_or("the leader has no table")?;
    task::harness::switch_current(leader);
    let threads = (0..n).map(|_| thread()).collect::<Result<Vec<_>, _>>()?;
    Ok(Group {
        leader,
        threads,
        table,
    })
}

fn end(g: &Group) -> Result<(), String> {
    reclaim_threads(&g.threads);
    task::harness::switch_current(task::KERNEL_TASK);
    task::harness::finish(g.leader, 0);
    task::reap_child().ok_or("the leader was not reapable")?;
    Ok(())
}
