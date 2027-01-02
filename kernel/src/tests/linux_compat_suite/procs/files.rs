//! The files, through `open`, `read`, `stat` and `getdents64`.

use super::*;
use crate::ipc::credentials::{self, Change, Cred, Whose};

/// Another process reads a process's `stat`, `status` and `comm`, and finds it
/// in `/proc`; names that are no pid, and a process that is gone, are `ENOENT`.
pub fn of_a_process() -> Result<(), String> {
    let g = group(0)?;
    let pid = g.leader;
    call_it(pid, b"worker");
    task::harness::switch_current(task::KERNEL_TASK);
    let dir = format!("/proc/{pid}");
    let (shown, name, fields) = stat_fields(&format!("{dir}/stat"))?;
    check!(shown == pid && name == "worker", "{shown} {name}");
    check!(fields[1] == "0", "parent {}", fields[1]);
    check!(
        fields[2] == format!("{}", task::process::pgid_of(pid))
            && fields[3] == format!("{}", task::process::sid_of(pid)),
        "group and session: {fields:?}"
    );
    check!(fields[17] == "1", "threads {}", fields[17]);
    for (key, want) in [
        ("Name", String::from("worker")),
        ("Tgid", format!("{pid}")),
        ("Pid", format!("{pid}")),
        ("PPid", String::from("0")),
        ("Uid", String::from("0\t0\t0\t0")),
        ("Threads", String::from("1")),
    ] {
        let got = row(&format!("{dir}/status"), key)?;
        check!(got == want, "{key}: {got:?}, not {want:?}");
    }
    check!(text(&format!("{dir}/comm"))? == "worker\n", "comm");
    let listed = list("/proc").map_err(|e| format!("list: {e:#x}"))?;
    for name in [&*format!("{pid}"), "self", "thread-self", "sys", "cmdline"] {
        check!(listed.iter().any(|n| n == name), "{name} in {listed:?}");
    }
    check!(!listed.iter().any(|n| n == "0"), "the kernel is listed");
    let inside = list(&dir).map_err(|e| format!("{dir}: {e:#x}"))?;
    check!(inside == ["stat", "status", "comm", "task"], "{inside:?}");
    check!(owner(&dir) == Ok((0o040_555, 0, 0)), "{:?}", owner(&dir));

    // The process itself: by number, and as `self`.
    task::harness::switch_current(pid);
    for file in ["stat", "status", "mounts", "mountinfo"] {
        let (own, number) = (format!("/proc/self/{file}"), format!("{dir}/{file}"));
        check!(text(&own)? == text(&number)?, "{file} by number");
    }
    check!(list(&dir) == list("/proc/self"), "{:?}", list(&dir));
    check!(
        owner("/proc/self") == owner(&dir) && owner(&dir) == Ok((0o040_555, 0, 0)),
        "{:?}",
        owner("/proc/self")
    );
    for link in ["exe", "cwd"] {
        let target = |base: &str| {
            let (name, mut buf) = (cpath(&format!("{base}/{link}")), [0u8; 64]);
            let n = sys(89, &[name.as_ptr() as u64, buf.as_mut_ptr() as u64, 64]);
            (n, buf)
        };
        let own = target("/proc/self");
        check!(
            (own.0 as i64) > 0 && target(&dir) == own,
            "{link} by number"
        );
    }
    task::harness::switch_current(task::KERNEL_TASK);

    let free = (1..task::MAX_TASKS)
        .rev()
        .find(|&slot| task::harness::state(slot).is_none())
        .ok_or("no free slot")?;
    let wrong = [
        String::from("/proc/0"),
        format!("/proc/0{pid}/stat"),
        format!("/proc/+{pid}/stat"),
        format!("/proc/{pid}x/stat"),
        String::from("/proc/99999999999999999999999/stat"),
        format!("/proc/{}/stat", task::MAX_TASKS),
        format!("/proc/{free}"),
        format!("/proc/{free}/stat"),
        format!("{dir}/nothing"),
        format!("{dir}/stat/x"),
        format!("{dir}/task/{free}/stat"),
        format!("{dir}/task/{pid}/task"),
        format!("{dir}/task/{pid}/stat/x"),
    ];
    check!(
        read(&format!("{dir}/mounts")) == Err(ENOENT),
        "another process's mount table"
    );
    for path in &wrong {
        check!(read(path) == Err(ENOENT), "{path}: {:?}", read(path));
        check!(owner(path) == Err(ENOENT), "{path}: {:?}", owner(path));
    }
    // Nobody writes here.
    let name = cpath(&format!("{dir}/comm"));
    for flags in [1, 2, 0o1000, 0o101] {
        let fd = sys(2, &[name.as_ptr() as u64, flags, 0o644]);
        check!((fd as i64) < 0, "opened with {flags:#o}");
    }
    teardown(&g)?;
    check!(read(&format!("{dir}/stat")) == Err(ENOENT), "it is gone");
    Ok(())
}

/// The threads of a process have files of their own below `task`, the process
/// adds them up, and a thread is no process.
pub fn of_threads() -> Result<(), String> {
    let g = group(2)?;
    let (pid, a, b) = (g.leader, g.threads[0], g.threads[1]);
    call_it(pid, b"lead");
    call_it(a, b"helper");
    let other = task::spawn_fork().map_err(to_string)?;
    task::harness::switch_current(task::KERNEL_TASK);
    let tasks = format!("/proc/{pid}/task");
    let mut want: Vec<String> = g.members().iter().map(|slot| format!("{slot}")).collect();
    want.sort_by_key(|name| name.parse::<usize>().unwrap_or(0));
    let got = list(&tasks).map_err(|e| format!("{tasks}: {e:#x}"))?;
    check!(got == want, "{got:?}, not {want:?}");
    check!(row(&format!("/proc/{pid}/status"), "Threads")? == "3", "3");
    let (shown, name, _) = stat_fields(&format!("{tasks}/{a}/stat"))?;
    check!(shown == a && name == "helper", "{shown} {name}");
    let status = format!("{tasks}/{a}/status");
    check!(
        row(&status, "Tgid")? == format!("{pid}") && row(&status, "Pid")? == format!("{a}"),
        "the thread's ids"
    );
    let inside = list(&format!("{tasks}/{a}")).map_err(|e| format!("{e:#x}"))?;
    check!(inside == ["stat", "status", "comm"], "{inside:?}");
    for path in [
        format!("/proc/{a}"),
        format!("/proc/{a}/stat"),
        format!("{tasks}/{other}/stat"),
        format!("/proc/{other}/task/{a}/stat"),
    ] {
        check!(read(&path) == Err(ENOENT), "{path}: {:?}", read(&path));
    }
    let listed = list("/proc").map_err(|e| format!("list: {e:#x}"))?;
    check!(!listed.contains(&format!("{a}")), "a thread is listed");

    // From a thread, `self` is the process and `thread-self` the thread.
    task::harness::switch_current(a);
    check!(text("/proc/self/comm")? == "lead\n", "self");
    check!(text("/proc/thread-self/comm")? == "helper\n", "thread-self");
    check!(
        text(&format!("/proc/self/task/{b}/comm"))? != "helper\n",
        "b"
    );
    check!(row("/proc/self/status", "Pid")? == format!("{pid}"), "Pid");

    task::harness::finish(other, 0);
    task::harness::switch_current(pid);
    task::reap_child().ok_or("the other was not reapable")?;

    // A finished thread is no thread; a finished leader is still the process.
    task::harness::switch_current(pid);
    reclaim_threads(&[b]);
    task::harness::switch_current(task::KERNEL_TASK);
    check!(row(&format!("/proc/{pid}/status"), "Threads")? == "2", "2");
    task::harness::finish(pid, 0);
    let (_, _, fields) = stat_fields(&format!("/proc/{pid}/stat"))?;
    check!(
        fields[0] == "Z" && fields[17] == "2",
        "a dead leader: {fields:?}"
    );
    reclaim_threads(&[a]);
    gone(pid)?;
    Ok(())
}

/// The letter for every state a task can be in, in both files.
pub fn states() -> Result<(), String> {
    let g = group(0)?;
    let pid = g.leader;
    task::harness::switch_current(task::KERNEL_TASK);
    let blocked = |wait| TaskState::Blocked {
        wait,
        deadline: None,
    };
    let asleep = [
        WaitKind::Futex,
        WaitKind::Terminal,
        WaitKind::ChildExit,
        WaitKind::Sleep,
        WaitKind::Pipe,
        WaitKind::UnixAccept,
        WaitKind::Poll,
        WaitKind::Slot,
    ];
    let mut cases: Vec<(TaskState, &str)> = asleep
        .iter()
        .map(|&wait| (blocked(wait), "S (sleeping)"))
        .collect();
    cases.push((blocked(WaitKind::Signal), "T (stopped)"));
    cases.push((blocked(WaitKind::Block), "D (disk sleep)"));
    cases.push((blocked(WaitKind::Work), "S (sleeping)"));
    cases.push((TaskState::Runnable, "R (running)"));
    for (state, words) in cases {
        task::harness::set_state(pid, state);
        let got = row(&format!("/proc/{pid}/status"), "State")?;
        check!(got == words, "{state:?}: {got}");
        let (_, _, fields) = stat_fields(&format!("/proc/{pid}/stat"))?;
        check!(words.starts_with(&*fields[0]), "{state:?}: {}", fields[0]);
    }
    task::harness::finish(pid, 0);
    let got = row(&format!("/proc/{pid}/status"), "State")?;
    check!(got == "Z (zombie)", "finished: {got}");
    task::reap_child().ok_or("the process was not reapable")?;
    Ok(())
}

/// A program names itself as it likes: nothing it calls itself adds a row to
/// `status` or moves the fields of `stat`.
pub fn names() -> Result<(), String> {
    let g = group(0)?;
    let pid = g.leader;
    task::harness::switch_current(task::KERNEL_TASK);
    for name in [
        &b"a b"[..],
        b"x) R 1 (y",
        b"z\nUid:\t7",
        b"back\\slash",
        b"\xff\xfe",
        b"fifteen-letters",
    ] {
        call_it(pid, name);
        let shown = String::from_utf8_lossy(name);
        let (at, called, fields) = stat_fields(&format!("/proc/{pid}/stat"))?;
        let want = shown.replace('\\', "\\\\").replace('\n', "\\n");
        check!(
            at == pid && called == want && fields[1] == "0",
            "{name:?}: {at} {called:?} {fields:?}"
        );
        let status = format!("/proc/{pid}/status");
        check!(row(&status, "Uid")? == "0\t0\t0\t0", "{name:?}: Uid");
        check!(
            text(&format!("/proc/{pid}/comm"))? == format!("{shown}\n"),
            "{name:?}: comm"
        );
        check!(row(&status, "Name")? == want, "{name:?}: Name");
        check!(
            text(&status)?.lines().count() == 8,
            "{name:?}: {:?}",
            text(&status)
        );
    }
    teardown(&g)
}

/// Another user sees that a process is there and what it does, not whose it is
/// or what it runs; a task that lowered itself is still its own user's.
pub fn other_users() -> Result<(), String> {
    let g = group(0)?;
    let pid = g.leader;
    call_it(pid, b"diary");
    let user = |uid| Cred::new(uid, uid, 0, 0, 0);
    credentials::set(pid, user(1000));
    task::harness::switch_current(task::KERNEL_TASK);
    let (dir, status) = (format!("/proc/{pid}"), format!("/proc/{pid}/status"));
    let as_user = |uid| credentials::set(task::KERNEL_TASK, user(uid));
    let result = (|| {
        as_user(1000);
        check!(row(&status, "Name")? == "diary", "its own user");
        check!(
            !text(&status)?.contains("ThreadSignals"),
            "the count is the process's own"
        );
        check!(
            row(&status, "Uid")? == "1000\t1000\t1000\t1000",
            "its own user"
        );
        check!(owner(&dir).map(|o| o.1) == Ok(1000), "{:?}", owner(&dir));
        as_user(1001);
        check!(
            row(&status, "Uid")? == "65534\t65534\t65534\t65534"
                && row(&status, "Gid")? == "65534\t65534\t65534\t65534",
            "the ids are told"
        );
        let all = format!(
            "{}{}{}",
            text(&status)?,
            text(&format!("{dir}/stat"))?,
            text(&format!("{dir}/comm"))?
        );
        check!(
            !all.contains("diary") && !all.contains("ThreadSignals"),
            "another user reads {all:?}"
        );
        check!(
            owner(&dir) == Ok((0o040_555, 65534, 65534)),
            "{:?}",
            owner(&dir)
        );
        let (_, _, fields) = stat_fields(&format!("{dir}/stat"))?;
        check!(fields[0] == "R" && fields[17] == "1", "{fields:?}");
        Ok(())
    })();
    credentials::set(task::KERNEL_TASK, Cred::ROOT);
    result?;
    // Root lowered to user 1001 is not 1001's to look into.
    credentials::set(pid, Cred::ROOT);
    credentials::change_ids(pid, Whose::User, Change::Each(None, Some(1001), None))
        .map_err(|error| format!("lower: {error:?}"))?;
    check!(row(&status, "Uid")? == "0\t1001\t0\t1001", "root's view");
    as_user(1001);
    let seen = row(&status, "Uid");
    credentials::set(task::KERNEL_TASK, Cred::ROOT);
    check!(seen? == "65534\t65534\t65534\t65534", "1001 is told");
    teardown(&g)
}

/// The files about the system: their values, and that they are only read.
pub fn system_files() -> Result<(), String> {
    fresh()?;
    // The table is empty but for the kernel.
    let most = task::free_slots();
    for (path, want) in [
        ("/proc/cmdline", String::from("\n")),
        ("/proc/sys/kernel/pid_max", format!("{}\n", task::MAX_TASKS)),
        ("/proc/sys/kernel/threads-max", format!("{}\n", most)),
        (
            "/proc/sys/fs/inotify/max_user_watches",
            format!("{}\n", crate::fs::watch::WATCHES_MAX),
        ),
        ("/proc/sys/kernel/tainted", String::from("0\n")),
        ("/proc/sys/kernel/ostype", String::from("LazyOS\n")),
        ("/proc/sys/kernel/hostname", String::from("lazyos\n")),
    ] {
        check!(text(path)? == want, "{path}: {:?}", text(path));
        let name = cpath(path);
        for flags in [1, 2] {
            let fd = sys(2, &[name.as_ptr() as u64, flags, 0]);
            check!((fd as i64) < 0, "{path} opened for writing");
        }
    }
    // What `uname` says.
    let mut uts = [0u8; 390];
    check!(sys(63, &[uts.as_mut_ptr() as u64]) == 0, "uname");
    let release = text("/proc/sys/kernel/osrelease")?;
    check!(
        uts[130..].starts_with(release.trim_end().as_bytes()),
        "osrelease {release:?}"
    );
    let names = |path: &str| list(path).map_err(|e| format!("{path}: {e:#x}"));
    check!(names("/proc/sys")? == ["fs", "kernel"], "/proc/sys");
    check!(names("/proc/sys/fs")? == ["inotify"], "/proc/sys/fs");
    check!(
        names("/proc/sys/fs/inotify")?.len() == 3,
        "/proc/sys/fs/inotify"
    );
    check!(names("/proc/sys/kernel")?.len() == 13, "/proc/sys/kernel");
    check!(
        read("/proc/sys/kernel/nothing") == Err(ENOENT),
        "a missing one"
    );
    Ok(())
}
