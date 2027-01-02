//! `/proc/<pid>`, `/proc/self`, `/proc/thread-self` and the `task/<tid>`
//! directories below the first two: `stat`, `status` and `comm` of a process
//! or of one thread.
//!
//! Each file is the answer of `os.lazy.process.v1`
//! ([`crate::ipc::kernel_services::process`]) in Linux's words, so what a caller
//! may know of another process is decided there. A process the caller may not
//! know of does not exist here. An id the caller is not told reads as 65534
//! (`nobody`), as an id Linux cannot show does.
//!
//! What the kernel does not keep (memory sizes, the start time, the faults) is
//! zero in `stat` and left out of `status`.

use alloc::borrow::Cow;
use alloc::format;
use alloc::string::{String, ToString as _};
use alloc::vec::Vec;

use crate::fs::vfs::{self, FileKind, Meta};
use crate::ipc::kernel_services::process::{self, wire};
use crate::latency::window::poll_point;
use crate::task;
use crate::task::cputime::Spent;

/// Who an entry belongs to when the caller may not be told.
const NOBODY: u32 = 65534;
/// Inode numbers of the entries: a run of [`INOS_EACH`] for each thread.
const FIRST_INO: u64 = 1 << 20;
const INOS_EACH: u64 = 16;

/// The files of one process or thread, in the order they are listed.
const FILES: &[(&str, File)] = &[
    ("stat", File::Stat),
    ("status", File::Status),
    ("comm", File::Comm),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum File {
    Stat,
    Status,
    Comm,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Node {
    /// `/proc/<pid>` or `/proc/<pid>/task/<tid>`.
    Dir,
    /// `/proc/<pid>/task`.
    Threads,
    File(File),
}

/// What a path names. Whether there is such a process is asked separately.
#[derive(Clone, Copy)]
struct Place {
    pid: usize,
    tid: Option<usize>,
    node: Node,
}

/// A pid as `/proc` spells it: decimal, without a leading zero.
fn number(text: &str) -> Option<usize> {
    let plain = text.bytes().all(|byte| byte.is_ascii_digit()) && !text.starts_with('0');
    plain.then(|| text.parse().ok())?
}

/// `path` with the caller's own pid written `self`, for the entries a process
/// is only shown of itself (`exe`, `cwd`, `fd`, the mount tables).
pub(super) fn as_self(path: &str) -> Cow<'_, str> {
    let own = path.strip_prefix("/proc/").and_then(|rest| {
        let (pid, entry) = rest.split_once('/').unwrap_or((rest, ""));
        (number(pid)? == task::linuxstate::tgid()).then_some(entry)
    });
    match own {
        None => Cow::Borrowed(path),
        Some("") => Cow::Borrowed("/proc/self"),
        Some(entry) => Cow::Owned(format!("/proc/self/{entry}")),
    }
}

impl Place {
    fn at(path: &str) -> Option<Place> {
        let mut parts = path.strip_prefix("/proc/")?.split('/');
        let (pid, mut tid) = match parts.next()? {
            "self" => (task::linuxstate::tgid(), None),
            "thread-self" => (task::linuxstate::tgid(), Some(task::current())),
            other => (number(other)?, None),
        };
        let mut next = parts.next();
        let mut node = Node::Dir;
        if next == Some("task") && tid.is_none() {
            next = parts.next();
            match next {
                None => node = Node::Threads,
                Some(thread) => {
                    tid = Some(number(thread)?);
                    next = parts.next();
                }
            }
        }
        if let Some(name) = next {
            let (_, file) = FILES.iter().find(|(file, _)| *file == name)?;
            node = Node::File(*file);
        }
        parts.next().is_none().then_some(Place { pid, tid, node })
    }

    fn info(self) -> Option<wire::ProcessInfo> {
        process::describe(self.pid, self.tid)
    }
}

/// Linux's letter and word for a `RunState`.
fn state_words(state: u32) -> (char, &'static str) {
    match state {
        wire::RUN_STATE_RUNNING => ('R', "running"),
        wire::RUN_STATE_DISK_WAIT => ('D', "disk sleep"),
        wire::RUN_STATE_STOPPED => ('T', "stopped"),
        wire::RUN_STATE_ZOMBIE => ('Z', "zombie"),
        _ => ('S', "sleeping"),
    }
}

/// The name for `stat` and `status`. A program names itself: a line break in the
/// name must not pass for the end of the line. Linux writes it the same way.
fn escaped(name: &str) -> String {
    name.replace('\\', "\\\\").replace('\n', "\\n")
}

/// `stat`: one line of 52 fields. Parentheses in the name stay, as on Linux:
/// readers look for the last `)`.
fn stat(info: &wire::ProcessInfo) -> String {
    let (letter, _) = state_words(info.state);
    let [user, system] = ticks(&info.time);
    let [children_user, children_system] = ticks(&info.children_time);
    let mut line = format!(
        "{} ({}) {letter} {} {} {} 0 -1 0 0 0 0 0 {} {} {} {} {} {} {} 0",
        info.tid,
        escaped(&info.name),
        info.parent,
        info.group,
        info.session,
        user,
        system,
        children_user,
        children_system,
        20 + info.nice,
        info.nice,
        info.threads,
    );
    // starttime vsize rss ... up to the 52 fields Linux prints.
    for _ in 22..=52 {
        line.push_str(" 0");
    }
    line.push('\n');
    line
}

/// Whole hundredths of a second.
fn ticks(time: &wire::CpuTime) -> [u64; 2] {
    super::clocks::ticks(Spent {
        user: time.user,
        system: time.system,
    })
}

/// A `status` row of ids: real, effective, saved and filesystem id, the last
/// always the effective one here.
fn id_row(ids: &Option<wire::OwnerIds>) -> String {
    let [real, effective, saved] = match ids {
        Some(ids) => [ids.real, ids.effective, ids.saved],
        None => [NOBODY; 3],
    };
    format!("{real}\t{effective}\t{saved}\t{effective}")
}

fn status(info: &wire::ProcessInfo) -> String {
    let (letter, word) = state_words(info.state);
    let name = escaped(&info.name);
    let mut text = format!(
        "Name:\t{name}\nState:\t{letter} ({word})\nTgid:\t{}\nPid:\t{}\nPPid:\t{}\n\
         Uid:\t{}\nGid:\t{}\nThreads:\t{}\n",
        info.pid,
        info.tid,
        info.parent,
        id_row(&info.user),
        id_row(&info.owner_group),
        info.threads,
    );
    if info.pid as usize == task::linuxstate::tgid() {
        let sent = task::linuxstate::thread_signals();
        text.push_str(&format!("LazyOS_ThreadSignals:\t{sent}\n"));
        let locked = crate::mem::vma::locked_bytes(crate::mem::active_space()) / 1024;
        text.push_str(&format!("VmLck:\t{locked:8} kB\n"));
    }
    text
}

fn render(file: File, info: &wire::ProcessInfo) -> String {
    match file {
        File::Stat => stat(info),
        File::Status => status(info),
        File::Comm => format!("{}\n", info.name),
    }
}

/// The bytes of the file at `path`, if it is one of these.
pub(super) fn contents(path: &str) -> Option<Vec<u8>> {
    let place = Place::at(path)?;
    let Node::File(file) = place.node else {
        return None;
    };
    Some(render(file, &place.info()?).into_bytes())
}

/// Metadata for the file or directory at `path`, if it is one of these.
pub(super) fn meta(path: &str) -> Option<Meta> {
    let place = Place::at(path)?;
    let info = place.info()?;
    let (kind, mode, size, which) = match place.node {
        Node::Dir => (FileKind::Dir, vfs::S_IFDIR | 0o555, 0, 1),
        Node::Threads => (FileKind::Dir, vfs::S_IFDIR | 0o555, 0, 2),
        Node::File(file) => {
            let size = render(file, &info).len() as u64;
            (FileKind::File, vfs::S_IFREG | 0o444, size, 3 + file as u64)
        }
    };
    let owner = |ids: &Option<wire::OwnerIds>| ids.as_ref().map_or(NOBODY, |ids| ids.effective);
    // A thread's own directory is not the process's.
    let which = which
        + if place.tid.is_some() {
            INOS_EACH / 2
        } else {
            0
        };
    Some(Meta {
        ino: FIRST_INO + u64::from(info.tid) * INOS_EACH + which,
        mode,
        uid: owner(&info.user),
        gid: owner(&info.owner_group),
        size,
        kind,
        times: vfs::Times::default(),
        nlink: 1,
    })
}

/// What the directory at `path` lists, `(name, is_directory)`, if it is one of
/// these.
pub(super) fn children(path: &str) -> Option<Vec<(String, bool)>> {
    let place = Place::at(path)?;
    match place.node {
        Node::File(_) => None,
        Node::Threads => {
            let mut names = Vec::new();
            let mut after = 0;
            loop {
                let page = process::threads(place.pid, after)?;
                let Some(&last) = page.last() else {
                    return Some(names);
                };
                names.extend(page.iter().map(|tid| (tid.to_string(), true)));
                after = last;
                poll_point();
            }
        }
        Node::Dir => {
            place.info()?;
            let files = FILES.iter().map(|(name, _)| (String::from(*name), false));
            let threads = place.tid.is_none().then(|| (String::from("task"), true));
            Some(files.chain(threads).collect())
        }
    }
}

/// The pids `/proc` lists.
pub(super) fn pids() -> Vec<String> {
    let mut names = Vec::new();
    let mut after = 0;
    loop {
        let page = process::list(after);
        let Some(&last) = page.last() else {
            return names;
        };
        names.extend(page.iter().map(|pid| pid.to_string()));
        after = last;
        poll_point();
    }
}
