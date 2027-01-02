//! `os.lazy.process.v1` (`idl/process.midl`): which processes there are and
//! what they are doing. The files under `/proc` are written from the same
//! functions ([`list`], [`describe`], [`system`]), so what a caller may be told
//! is decided here, once, for both (docs/architecture/procfs.md):
//!
//! * a confined task sees its own process and no other;
//! * anybody else sees every process, as `top` does, but the ids and the name a
//!   program gave itself of its own user's only.
//!
//! How a thread is scheduled is read and changed by the functions of the Linux
//! calls ([`scheduling`]), and what became of a child is told by theirs ([`child`]).

use alloc::string::String;
use alloc::vec::Vec;

use libmessenger::client::Errno;
use libmessenger::server::{bad_reply, Caller, Fault};
use libmessenger::ParcelView;
pub use messenger_generated::os_lazy_process_v1 as wire;

use super::{encode, Request};
use crate::ipc::confine;
use crate::ipc::credentials::{self, Ids};
use crate::process::linux::scheduling;
use crate::process::linux::{HOST_NAME, OS_TYPE, RELEASE};
use crate::task::cputime::{self, Spent, Whose};
use crate::task::process::view::{self, ProcView};
use crate::task::{self, TaskState, WaitKind};

mod child;

/// The registry name.
pub const NAME: &str = wire::SERVICE_NAME;
/// The interface id.
pub const INTERFACE: u64 = wire::INTERFACE_ID;

/// Most bytes in a name.
const NAME_MAX: usize = 15;
/// Most ids in one answer.
const PAGE: usize = 256;

/// Answer one request as the current task.
pub fn serve(parcel: &ParcelView<'_>) -> Vec<u8> {
    let reply = wire::dispatch(&mut Processes, &Request(parcel));
    encode(&reply, || {
        bad_reply(parcel.header.interface_id, parcel.header.method)
    })
}

/// The interface's handler. It keeps nothing between calls.
struct Processes;

impl wire::Server for Processes {
    fn list(&mut self, _cx: &Caller, after: u32) -> Result<Vec<u32>, Fault> {
        Ok(ids(list(after as usize)))
    }

    fn describe(&mut self, _cx: &Caller, pid: u32) -> Result<wire::ProcessInfo, Fault> {
        describe(named(pid), None).ok_or_else(gone)
    }

    fn list_threads(&mut self, _cx: &Caller, pid: u32, after: u32) -> Result<Vec<u32>, Fault> {
        threads(named(pid), after as usize)
            .map(ids)
            .ok_or_else(gone)
    }

    fn describe_thread(
        &mut self,
        _cx: &Caller,
        pid: u32,
        tid: u32,
    ) -> Result<wire::ProcessInfo, Fault> {
        describe(named(pid), Some(tid as usize)).ok_or_else(gone)
    }

    fn get_scheduling(&mut self, _cx: &Caller, tid: u32) -> Result<wire::Scheduling, Fault> {
        scheduling::get(tid).map_err(refused)
    }

    fn set_scheduling(
        &mut self,
        _cx: &Caller,
        tid: u32,
        scheduling: wire::Scheduling,
    ) -> Result<(), Fault> {
        scheduling::set(tid, &scheduling).map_err(refused)
    }

    fn wait_child(
        &mut self,
        _cx: &Caller,
        pid: u32,
        changes: bool,
        keep: bool,
        wait_ms: u32,
    ) -> Result<wire::ChildNews, Fault> {
        child::wait(pid, changes, keep, wait_ms)
    }

    fn system(&mut self, _cx: &Caller) -> Result<wire::SystemInfo, Fault> {
        Ok(system())
    }
}

fn refused(errno: u64) -> Fault {
    Fault::errno(Errno::new(errno as i64))
}

fn gone() -> Fault {
    Fault::errno(Errno::SRCH)
}

/// The process a request names: 0 is the caller's own.
fn named(pid: u32) -> usize {
    match pid {
        0 => task::linuxstate::tgid(),
        pid => pid as usize,
    }
}

/// Slots as the ids they are. There are [`task::MAX_TASKS`] at most.
fn ids(slots: Vec<usize>) -> Vec<u32> {
    slots.into_iter().map(|slot| slot as u32).collect()
}

/// Whether the caller may know of its own process only.
fn alone() -> bool {
    confine::confined(credentials::of(task::current()).label_id)
}

/// Whether the caller may know of process `pid` at all. The scheduling calls ask
/// this too.
pub fn in_sight(pid: usize) -> bool {
    pid == task::linuxstate::tgid() || !alone()
}

/// The pids above `after` the caller may know of, lowest first, [`PAGE`] at
/// most.
pub fn list(after: usize) -> Vec<usize> {
    if !alone() {
        return view::processes(after, PAGE);
    }
    let own = task::linuxstate::tgid();
    (own > after).then_some(own).into_iter().collect()
}

/// The threads of process `pid` above `after`, [`PAGE`] at most; `None` when
/// the caller knows of no such process.
pub fn threads(pid: usize, after: usize) -> Option<Vec<usize>> {
    in_sight(pid).then(|| view::threads(pid, after, PAGE))?
}

/// Process `pid`, or its thread `tid`, as far as the caller may be told;
/// `None` when it knows of none.
pub fn describe(pid: usize, tid: Option<usize>) -> Option<wire::ProcessInfo> {
    let seen = in_sight(pid).then(|| view::view(pid, tid))??;
    let itself = pid == task::linuxstate::tgid();
    let own = itself || seen.own;
    Some(wire::ProcessInfo {
        pid: seen.pid as u32,
        tid: seen.tid as u32,
        parent: seen.ppid as u32,
        group: seen.pgid as u32,
        session: seen.sid as u32,
        state: state(seen.state),
        threads: seen.threads as u32,
        nice: i32::from(seen.nice),
        cpu_ticks: seen.cpu_ticks,
        name: name(&seen, own),
        user: own.then(|| owner(seen.users)),
        owner_group: own.then(|| owner(seen.groups)),
        time: cpu_time_of(told(seen.time, own)),
        // Its children may have been another user's: a wait told it, and it alone.
        children_time: cpu_time_of(told(seen.children, itself)),
    })
}

/// What `whose` ran for, as far as the caller may be told (the CPU-time clocks of
/// the Linux calls ask here); `None` when it knows of none.
pub fn cpu_time(whose: Whose) -> Option<Spent> {
    let pid = match whose {
        Whose::Process(pid) => pid,
        Whose::Thread(slot) => task::family::process_of(slot),
    };
    let spent = in_sight(pid).then(|| cputime::spent(whose))??;
    let own = pid == task::linuxstate::tgid() || credentials::seen_by(task::current(), pid).2;
    Some(told(spent, own))
}

/// How finely the time is told: what another user's program does must not be
/// read off how long it takes.
fn told(spent: Spent, own: bool) -> Spent {
    if own {
        spent
    } else {
        spent.coarse()
    }
}

fn cpu_time_of(spent: Spent) -> wire::CpuTime {
    wire::CpuTime {
        user: spent.user,
        system: spent.system,
    }
}

/// The name the program goes by for its own user, the kernel's name for the
/// task (what syscalls 13 and 14 tell everybody) for anybody else.
fn name(view: &ProcView, own: bool) -> String {
    let (bytes, len) = &view.comm;
    if own {
        short(&String::from_utf8_lossy(&bytes[..*len]))
    } else {
        short(view.kernel_name)
    }
}

/// As much of `name` as the interface promises at most, in whole characters.
fn short(name: &str) -> String {
    let end = name.floor_char_boundary(NAME_MAX);
    String::from(&name[..end])
}

fn owner(ids: Ids) -> wire::OwnerIds {
    wire::OwnerIds {
        real: ids.real,
        effective: ids.effective,
        saved: ids.saved,
    }
}

/// The `RunState` of a task.
fn state(state: TaskState) -> u32 {
    match state {
        TaskState::Runnable => wire::RUN_STATE_RUNNING,
        TaskState::Done => wire::RUN_STATE_ZOMBIE,
        TaskState::Blocked { wait, .. } => match wait {
            WaitKind::Signal => wire::RUN_STATE_STOPPED,
            WaitKind::Block => wire::RUN_STATE_DISK_WAIT,
            _ => wire::RUN_STATE_SLEEPING,
        },
    }
}

/// What the system says about itself. A pid is a slot of the task table.
pub fn system() -> wire::SystemInfo {
    wire::SystemInfo {
        pid_max: task::MAX_TASKS as u32,
        threads_max: task::kstack::usable_slots().len() as u32,
        tainted: 0,
        command_line: String::new(),
        os_type: String::from(OS_TYPE),
        release: String::from(RELEASE),
        host_name: String::from(HOST_NAME),
    }
}
