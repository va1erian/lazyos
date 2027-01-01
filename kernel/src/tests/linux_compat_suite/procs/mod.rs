//! `/proc/<pid>` and `os.lazy.process.v1` (docs/architecture/procfs.md): the
//! files of a process and of its threads, what another user is told of them,
//! the same answers through Messenger, and a soak of processes that come and go
//! while they are read.

use super::threadsig::group::{group, reclaim_threads, teardown, thread, Group};
use super::*;
use crate::task::{TaskState, WaitKind};
use crate::tests::vfs_client::{code, with_services, Direct};
use messenger_generated::os_lazy_process_v1 as wire;

mod files;
mod service;
mod soak;
mod stamps;
mod threads;

type Client = wire::Client<Direct>;

pub(in crate::tests) const CASES: &[(&str, Test)] = &[
    ("proc_files_of_a_process", files::of_a_process),
    ("proc_files_of_threads", files::of_threads),
    ("proc_cpu_time_never_falls", threads::cpu_time_never_falls),
    ("proc_exec_from_a_thread", threads::exec_from_a_thread),
    ("proc_group_is_the_process", threads::group_is_the_process),
    ("proc_group_signal_is_one", threads::group_signal_is_one),
    (
        "proc_lowered_thread_signals_its_own",
        threads::lowered_thread_signals_its_own,
    ),
    (
        "proc_stamps_reach_the_leader",
        threads::stamps_reach_the_leader,
    ),
    (
        "proc_stamp_narrower_label_stays",
        stamps::narrower_label_stays,
    ),
    ("proc_stamp_read_by_pid", stamps::read_by_pid),
    ("proc_stamp_recorded_by_pid", stamps::recorded_by_pid),
    ("proc_stamp_soak", stamps::stamp_soak),
    (
        "proc_native_exec_from_a_thread",
        threads::native_exec_from_a_thread,
    ),
    ("proc_thread_pages", threads::pages),
    ("proc_states", files::states),
    ("proc_names", files::names),
    ("proc_other_users", files::other_users),
    ("proc_system_files", files::system_files),
    ("proc_service_methods", service::methods),
    ("proc_service_pages", service::pages),
    ("proc_soak", soak::soak),
    ("proc_exec_soak", soak::execs),
];

const ENOENT: u64 = neg(2);

/// Open `path`, read it whole in small pieces, and close it.
fn read(path: &str) -> Result<String, u64> {
    let name = cpath(path);
    let fd = sys(2, &[name.as_ptr() as u64, 0, 0]);
    if (fd as i64) < 0 {
        return Err(fd);
    }
    let mut all = Vec::new();
    let mut piece = [0u8; 61];
    loop {
        let n = sys(0, &[fd, piece.as_mut_ptr() as u64, piece.len() as u64]);
        if (n as i64) <= 0 {
            break;
        }
        all.extend_from_slice(&piece[..n as usize]);
    }
    sys(3, &[fd]);
    String::from_utf8(all).map_err(|_| neg(84))
}

fn text(path: &str) -> Result<String, String> {
    read(path).map_err(|code| format!("{path}: {code:#x}"))
}

/// The fields of a `stat` line: the pid, the name, then the rest.
fn stat_fields(path: &str) -> Result<(usize, String, Vec<String>), String> {
    let line = text(path)?;
    let (pid, rest) = line.split_once(" (").ok_or("no name")?;
    let (name, rest) = rest.rsplit_once(") ").ok_or("no end of the name")?;
    let fields: Vec<String> = rest.trim_end().split(' ').map(String::from).collect();
    check!(
        fields.len() == 50,
        "{} fields in {line:?}",
        fields.len() + 2
    );
    let pid = pid.parse().map_err(|_| format!("pid in {line:?}"))?;
    Ok((pid, String::from(name), fields))
}

/// A row of a `status` file.
fn row(path: &str, name: &str) -> Result<String, String> {
    let text = text(path)?;
    let head = format!("{name}:\t");
    let found = text.lines().find_map(|line| line.strip_prefix(&*head));
    found
        .map(String::from)
        .ok_or_else(|| format!("no {name} in {text:?}"))
}

/// The names the directory at `path` lists, less `.` and `..`.
fn list(path: &str) -> Result<Vec<String>, u64> {
    let name = cpath(path);
    let fd = sys(2, &[name.as_ptr() as u64, DIRECTORY, 0]);
    if (fd as i64) < 0 {
        return Err(fd);
    }
    let mut names = Vec::new();
    let mut buf = [0u8; 400];
    loop {
        let n = sys(217, &[fd, buf.as_mut_ptr() as u64, buf.len() as u64]);
        if (n as i64) <= 0 {
            break;
        }
        let mut at = 0;
        while at < n as usize {
            let len = u16::from_le_bytes([buf[at + 16], buf[at + 17]]) as usize;
            let name = &buf[at + 19..at + len];
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            names.push(String::from_utf8_lossy(&name[..end]).into_owned());
            at += len;
        }
    }
    sys(3, &[fd]);
    names.retain(|name| name != "." && name != "..");
    Ok(names)
}

const DIRECTORY: u64 = crate::process::linux::abi::O_DIRECTORY;

/// `st_mode`, `st_uid` and `st_gid` of `path`.
fn owner(path: &str) -> Result<(u32, u32, u32), u64> {
    let name = cpath(path);
    let mut stat = [0u8; 144];
    match sys(4, &[name.as_ptr() as u64, stat.as_mut_ptr() as u64]) {
        0 => {
            let word = |at: usize| {
                u32::from_le_bytes([stat[at], stat[at + 1], stat[at + 2], stat[at + 3]])
            };
            Ok((word(24), word(28), word(32)))
        }
        code => Err(code),
    }
}

/// Collect the finished process `pid`, unless the last thread's reclamation has
/// taken it along (the kernel, its parent, waits for nobody).
fn gone(pid: usize) -> Result<(), String> {
    task::harness::switch_current(task::KERNEL_TASK);
    if task::harness::state(pid).is_some() {
        task::reap_child().ok_or("the process was not reapable")?;
    }
    check!(task::harness::state(pid).is_none(), "{pid} is still there");
    Ok(())
}

/// Name the program `slot` runs.
fn call_it(slot: usize, name: &[u8]) {
    task::linuxstate::with_extras_of(slot, |extras| {
        extras.comm = [0; 16];
        extras.comm[..name.len()].copy_from_slice(name);
    });
}

/// Run `body` with a client of the process service.
fn with_client(body: impl FnOnce(&Client) -> Result<(), String>) -> Result<(), String> {
    with_services(|_| {
        let client = Client::try_connect(Direct).map_err(|e| String::from(e.message()))?;
        body(&client)
    })
}

fn said(error: libmessenger::client::CallError) -> String {
    String::from(error.message())
}
