//! `os.lazy.process.v1` (`ipc::kernel_services::process`).

use super::*;
use crate::tests::parked;

/// Every method, its refusals, and that the files say the same.
pub fn methods() -> Result<(), String> {
    let g = group(1)?;
    let (pid, tid) = (g.leader as u32, g.threads[0] as u32);
    call_it(g.leader, b"worker");
    call_it(g.threads[0], b"helper");
    task::linuxstate::with_extras_of(g.leader, |extras| extras.sched.nice = 5);
    task::harness::switch_current(task::KERNEL_TASK);
    with_client(|client| {
        let info = client.describe(pid).map_err(said)?;
        check!(
            info.pid == pid
                && info.tid == pid
                && info.parent == 0
                && info.threads == 2
                && info.nice == 5
                && info.name == "worker"
                && info.state == wire::RUN_STATE_RUNNING,
            "{info:?}"
        );
        let user = info.user.as_ref().ok_or("no user")?;
        check!(
            (user.real, user.effective, user.saved) == (0, 0, 0),
            "{user:?}"
        );
        let (_, _, fields) = stat_fields(&format!("/proc/{pid}/stat"))?;
        check!(
            fields[15] == "25" && fields[16] == "5" && fields[17] == "2",
            "the file differs: {fields:?}"
        );
        let one = client.describe_thread(pid, tid).map_err(said)?;
        check!(
            one.pid == pid && one.tid == tid && one.name == "helper" && one.threads == 2,
            "{one:?}"
        );
        let mut both = [pid, tid];
        both.sort();
        check!(
            client.list_threads(pid, 0).map_err(said)? == both,
            "threads"
        );
        check!(
            client.list_threads(pid, both[0]).map_err(said)? == [both[1]],
            "threads above the first"
        );
        let all = client.list(0).map_err(said)?;
        check!(
            all.contains(&pid) && !all.contains(&tid) && !all.contains(&0),
            "{all:?}"
        );
        check!(!client.list(pid).map_err(said)?.contains(&pid), "above it");
        for (what, got) in [
            ("a thread", code(client.describe(tid))),
            ("no such pid", code(client.describe(u32::MAX))),
            ("the process of a thread", code(client.list_threads(tid, 0))),
            ("no such thread", code(client.describe_thread(pid, 0))),
            (
                "a far thread",
                code(client.describe_thread(pid, task::MAX_TASKS as u32)),
            ),
        ] {
            check!(got == 3, "{what} gave {got}, not ESRCH");
        }
        // At most 15 bytes, whatever the program calls itself.
        call_it(g.leader, &[0xff; 15]);
        let name = client.describe(pid).map_err(said)?.name;
        check!(name.len() == 15, "a name of {} bytes", name.len());
        // 0 is the caller's own, from a thread too.
        task::harness::switch_current(g.threads[0]);
        let own = Client::try_connect(Direct)
            .map_err(said)
            .and_then(|client| client.describe(0).map_err(said));
        task::harness::switch_current(task::KERNEL_TASK);
        check!(own.as_ref().map(|own| own.pid) == Ok(pid), "{own:?}");
        let system = client.system().map_err(said)?;
        check!(
            system.pid_max == task::MAX_TASKS as u32
                && system.tainted == 0
                && system.command_line.is_empty()
                && text("/proc/sys/kernel/osrelease")? == format!("{}\n", system.release),
            "{system:?}"
        );
        Ok(())
    })?;
    teardown(&g)
}

/// More processes than one answer holds: `List` goes on where it stopped, and
/// `/proc` lists every one once.
pub fn pages() -> Result<(), String> {
    fresh()?;
    let mut slots = Vec::new();
    for _ in 0..300 {
        slots.push(parked::task()?);
    }
    with_client(|client| {
        let (mut all, mut after, mut rounds) = (Vec::new(), 0, 0);
        loop {
            let page = client.list(after).map_err(said)?;
            let Some(&last) = page.last() else { break };
            check!(page.len() <= 256, "a page of {}", page.len());
            all.extend(page);
            after = last;
            rounds += 1;
        }
        check!(rounds >= 2, "one page was enough");
        check!(all.is_sorted_by(|a, b| a < b), "not in order");
        check!(
            slots.iter().all(|&slot| all.contains(&(slot as u32))),
            "a process is missing"
        );
        let listed = list("/proc").map_err(|e| format!("list: {e:#x}"))?;
        let pids: Vec<u32> = listed.iter().filter_map(|n| n.parse().ok()).collect();
        check!(pids == all, "{} listed, {} told", pids.len(), all.len());
        Ok(())
    })?;
    for slot in slots {
        task::harness::finish(slot, 0);
    }
    task::harness::reset();
    Ok(())
}
