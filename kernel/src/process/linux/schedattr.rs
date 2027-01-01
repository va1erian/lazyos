//! `sched_setattr` (314) and `sched_getattr` (315), and the rules every call
//! that changes a policy or a nice value goes by ([`super::schedcalls`] has the
//! others, `os.lazy.process.v1` is the native one).
//!
//! LazyOS schedules by class and stride weight ([`crate::task::nice`]), not by
//! Linux policies, so the calls do what can be honoured and refuse the rest:
//!
//! * `SCHED_OTHER`, `SCHED_BATCH` and `SCHED_IDLE` are accepted. The nice value
//!   becomes the task's weight (`SCHED_IDLE` the smallest one); the policy and
//!   nice value are kept and read back by `sched_getattr`. BATCH and OTHER
//!   differ only in the name; `SCHED_IDLE` ignores the attr's nice value and
//!   keeps the task's own, as Linux does. Lowering a nice value, leaving `SCHED_IDLE` or
//!   clearing `reset_on_fork` takes privilege, as on Linux with
//!   `RLIMIT_NICE` 0.
//! * `SCHED_FIFO`, `SCHED_RR` and `SCHED_DEADLINE` are `EPERM` without
//!   privilege, as on Linux without `CAP_SYS_NICE`. With it they are `EINVAL`:
//!   LazyOS has no such policy to give.
//! * The utilization-clamp flags are `EOPNOTSUPP` (a Linux kernel built
//!   without `CONFIG_UCLAMP_TASK` answers the same).
//! * Every change is a [`SchedChange`] that [`decide`] judges, so no call gives
//!   more than another.
//! * `pid` is a thread id (a task slot) checked on all 64 bits ([`target`]).
//!   Without privilege a caller may change only tasks of its own process
//!   (same thread-group leader) and uid: a native service task that shares the
//!   uid of a session is not its to re-weight. Reading is open, but for a confined
//!   caller no process but its own is there (`ESRCH`).
//!
//! Privilege is `CAP_SYS_ADMIN` (LazyOS has no `CAP_SYS_NICE`; nobody is root
//! and a session user holds no capability). The size handling is Linux's:
//! `E2BIG` for a `sched_attr` that is too small or has unknown non-zero tail
//! bytes, with the size it knows (56) written back in every case, and
//! `sched_getattr` writes `min(size, 56)` bytes, never more.

use crate::ipc::credentials::{self, CAP_SYS_ADMIN};
use crate::ipc::kernel_services;
use crate::task::{self, linuxstate::SchedState, nice, SchedGroup, SchedTarget, UpdateError};
use crate::user_ptr;
use alloc::vec;

use super::errno::{err, E2BIG, EACCES, EFAULT, EINVAL, EOPNOTSUPP, EPERM, ESRCH};

pub(super) const SCHED_OTHER: u32 = 0;
pub(super) const SCHED_FIFO: u32 = 1;
pub(super) const SCHED_RR: u32 = 2;
pub(super) const SCHED_BATCH: u32 = 3;
pub(super) const SCHED_IDLE: u32 = 5;
pub(super) const SCHED_DEADLINE: u32 = 6;

const FLAG_RESET_ON_FORK: u64 = 0x01;
const FLAG_RECLAIM: u64 = 0x02;
const FLAG_DL_OVERRUN: u64 = 0x04;
const FLAG_KEEP_POLICY: u64 = 0x08;
const FLAG_KEEP_PARAMS: u64 = 0x10;
const FLAG_UTIL_CLAMP: u64 = 0x20 | 0x40;
const FLAG_ALL: u64 = 0x7f;

/// `sizeof(struct sched_attr)` in the first version, and now.
const SIZE_VER0: usize = 48;
const SIZE_NOW: usize = 56;
/// Largest `sched_attr` size accepted: a page, as Linux does.
const MAX_ATTR_SIZE: usize = crate::mem::PAGE_SIZE as usize;
/// Highest real-time priority Linux accepts.
pub(super) const MAX_RT_PRIO: u32 = 99;

/// What a call asks for. What is `None` stays as it is.
#[derive(Default)]
pub(super) struct SchedChange {
    pub(super) policy: Option<u32>,
    pub(super) nice: Option<i32>,
    pub(super) priority: u32,
    pub(super) reset: Reset,
    /// The `FLAG_*` of `sched_setattr`; `policy`, `nice` and `reset` say what
    /// those about them do.
    pub(super) flags: u64,
    pub(super) runtime: u64,
    pub(super) deadline: u64,
    pub(super) period: u64,
}

/// What becomes of `reset_on_fork`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Reset {
    #[default]
    Clear,
    Set,
    Keep,
}

fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap_or_default())
}

fn le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap_or_default())
}

/// Read the caller's `sched_attr` (`Err` is the errno to return), as
/// Linux's `sched_copy_attr` does.
fn read_attr(uattr: u64) -> Result<SchedChange, u64> {
    let Ok(declared) = user_ptr::try_read::<u32>(uattr) else {
        return Err(err(EFAULT));
    };
    // A zero size means the first version's.
    let size = if declared == 0 {
        SIZE_VER0
    } else {
        declared as usize
    };
    if !(SIZE_VER0..=MAX_ATTR_SIZE).contains(&size) {
        let _ = user_ptr::try_write::<u32>(uattr, SIZE_NOW as u32);
        return Err(err(E2BIG));
    }
    let known = size.min(SIZE_NOW);
    let mut raw = [0u8; SIZE_NOW];
    if user_ptr::try_copy_from(uattr, &mut raw[..known]).is_err() {
        return Err(err(EFAULT));
    }
    // A newer struct is fine only when what this kernel does not know is zero.
    if size > SIZE_NOW {
        // At most `MAX_ATTR_SIZE` bytes (checked above).
        let tail = user_ptr::field(uattr, SIZE_NOW as u64)
            .map_err(|_| err(EFAULT))
            .and_then(|at| user_ptr::try_read_vec(at, size - SIZE_NOW).map_err(|_| err(EFAULT)));
        match tail.map(|tail| tail.iter().all(|&b| b == 0)) {
            Ok(true) => {}
            Ok(false) => {
                let _ = user_ptr::try_write::<u32>(uattr, SIZE_NOW as u32);
                return Err(err(E2BIG));
            }
            Err(e) => return Err(e),
        }
    }
    let flags = le64(&raw, 8);
    let keep_policy = flags & FLAG_KEEP_POLICY != 0;
    Ok(SchedChange {
        policy: (!keep_policy).then(|| le32(&raw, 4)),
        nice: (flags & FLAG_KEEP_PARAMS == 0).then(|| le32(&raw, 16) as i32),
        // Linux keeps the flag with the policy.
        reset: match flags & FLAG_RESET_ON_FORK {
            _ if keep_policy => Reset::Keep,
            0 => Reset::Clear,
            _ => Reset::Set,
        },
        flags,
        priority: le32(&raw, 20),
        runtime: le64(&raw, 24),
        deadline: le64(&raw, 32),
        period: le64(&raw, 40),
    })
}

/// Linux's `__checkparam_dl`, for the part that is about the numbers.
fn deadline_params_ok(attr: &SchedChange) -> bool {
    const MIN_RUNTIME: u64 = 1 << 10;
    let period = if attr.period == 0 {
        attr.deadline
    } else {
        attr.period
    };
    attr.deadline != 0
        && attr.runtime >= MIN_RUNTIME
        && attr.runtime <= attr.deadline
        && attr.deadline <= period
}

fn privileged() -> bool {
    credentials::of(task::current()).has_cap(CAP_SYS_ADMIN)
}

/// Largest pid the calls accept (`pid_t` is an `int`; the register holds the
/// rest of the 64 bits, which must not be dropped: 1 << 32 is not the caller).
pub(super) const PID_MAX: u64 = i32::MAX as u64;

/// The slot `pid` names (0 is the caller), or the errno: `EINVAL` for a value
/// that is no `pid_t` (checked on all 64 bits, before any lookup), `ESRCH` for
/// a slot with no task. A tid is the task's slot, as `gettid` reports it.
pub(super) fn target(pid: u64) -> Result<usize, u64> {
    if pid > PID_MAX {
        return Err(err(EINVAL));
    }
    named(pid as usize).ok_or(err(ESRCH))
}

/// The slot of the task `tid` names, 0 being the caller, if the caller may know
/// of it.
pub(super) fn named(tid: usize) -> Option<usize> {
    if tid == 0 {
        return Some(task::current());
    }
    task::sched_named(tid).filter(|slot| in_sight(*slot))
}

/// Whether the caller may know of the task in `slot`: a confined one only of its
/// own process, as in `/proc`.
pub(super) fn in_sight(slot: usize) -> bool {
    kernel_services::process::in_sight(task::family::process_of(slot))
}

/// `sched_setattr(pid, attr, flags)`.
pub(super) fn sys_sched_setattr(pid: u64, uattr: u64, flags: u64) -> u64 {
    if uattr == 0 || pid > PID_MAX || flags as u32 != 0 {
        return err(EINVAL);
    }
    let attr = match read_attr(uattr) {
        Ok(attr) => attr,
        Err(errno) => return errno,
    };
    let slot = match target(pid) {
        Ok(slot) => slot,
        Err(errno) => return errno,
    };
    match apply(slot, &attr) {
        Ok(()) => 0,
        Err(errno) => err(errno),
    }
}

/// Who is asking, as far as the rules go.
struct Caller {
    allowed: bool,
    uid: u32,
    /// The caller's thread-group leader (`getpid`).
    leader: usize,
}

impl Caller {
    fn current() -> Self {
        Self {
            allowed: privileged(),
            uid: credentials::of(task::current()).uid,
            leader: task::linuxstate::tgid(),
        }
    }

    /// Whether `target` is the caller's to change. Without privilege only its
    /// own process is: a native service task that happens to share the uid is
    /// not.
    fn may_change(&self, target: &SchedTarget) -> bool {
        self.allowed || (target.cred.uid == self.uid && target.leader == self.leader)
    }
}

/// Validate and apply `change` to `slot`; the errno on refusal. The decision,
/// the stored state and the weight are one step under the task-table lock
/// ([`task::sched_update`]), so no other thread's change can fall between the
/// checks and the store.
pub(super) fn apply(slot: usize, change: &SchedChange) -> Result<(), u64> {
    let caller = Caller::current();
    update(slot, |target| decide(change, &caller, &target))
}

/// Give `slot`, one of `group`, the nice value `level` and leave the rest (`setpriority`).
/// Raising its importance is `EACCES`, as on Linux, and not `EPERM`.
pub(super) fn renice(group: SchedGroup, slot: usize, level: i32) -> Result<(), u64> {
    let caller = Caller::current();
    let changed = task::sched_update_in(group, slot, |target| {
        if !caller.may_change(&target) {
            return Err(EPERM);
        }
        if level < i32::from(target.state.nice) && !caller.allowed {
            return Err(EACCES);
        }
        Ok(SchedState {
            nice: level as i8,
            ..target.state
        })
    });
    changed.map_err(errno_of)
}

/// Whether the caller may change how `slot` is scheduled at all.
pub(super) fn may_change(slot: usize) -> bool {
    let caller = Caller::current();
    let seen = task::sched_update(slot, |target| Err(caller.may_change(&target)));
    matches!(seen, Err(UpdateError::Refused(true)))
}

fn update(
    slot: usize,
    decide: impl FnOnce(SchedTarget) -> Result<SchedState, u64>,
) -> Result<(), u64> {
    task::sched_update(slot, decide).map_err(errno_of)
}

fn errno_of(error: UpdateError<u64>) -> u64 {
    match error {
        UpdateError::NoSuchTask => ESRCH,
        UpdateError::Refused(errno) => errno,
    }
}

/// The state `attr` asks `target` to have, or the errno that refuses it. Runs
/// under the task-table lock: pure, no allocation.
fn decide(attr: &SchedChange, caller: &Caller, target: &SchedTarget) -> Result<SchedState, u64> {
    let old = target.state;
    if attr.flags & !FLAG_ALL != 0 {
        return Err(EINVAL);
    }
    let policy = attr.policy.unwrap_or(u32::from(old.policy));
    if !matches!(
        policy,
        SCHED_OTHER | SCHED_FIFO | SCHED_RR | SCHED_BATCH | SCHED_IDLE | SCHED_DEADLINE
    ) {
        return Err(EINVAL);
    }
    let realtime = matches!(policy, SCHED_FIFO | SCHED_RR);
    let deadline = policy == SCHED_DEADLINE;
    if (deadline && !deadline_params_ok(attr))
        || (!deadline && attr.flags & (FLAG_RECLAIM | FLAG_DL_OVERRUN) != 0)
        || realtime != (attr.priority != 0)
        || (realtime && attr.priority > MAX_RT_PRIO)
    {
        return Err(EINVAL);
    }
    if attr.flags & FLAG_UTIL_CLAMP != 0 {
        return Err(EOPNOTSUPP);
    }
    let reset_on_fork = match attr.reset {
        Reset::Clear => false,
        Reset::Set => true,
        Reset::Keep => old.reset_on_fork,
    };
    // As in Linux's `__sched_setscheduler`, a nice value belongs to the fair
    // policies only: `SCHED_IDLE` neither applies `sched_nice` nor needs
    // privilege for it (a zeroed attr, which `chrt --idle` sends, must work).
    let new_nice = match attr.nice {
        Some(level) if policy != SCHED_IDLE => level.clamp(nice::MIN_NICE, nice::MAX_NICE),
        _ => i32::from(old.nice),
    };

    if realtime || deadline {
        return Err(if caller.allowed { EINVAL } else { EPERM });
    }
    let raises = new_nice < i32::from(old.nice);
    let leaves_idle = old.is_idle() && policy != SCHED_IDLE;
    let unsets_reset = old.reset_on_fork && !reset_on_fork;
    let needs = raises || leaves_idle || unsets_reset;
    if !caller.may_change(target) || (needs && !caller.allowed) {
        return Err(EPERM);
    }
    Ok(SchedState {
        policy: policy as u8,
        reset_on_fork,
        nice: new_nice as i8,
    })
}

/// `sched_getattr(pid, attr, size, flags)`.
pub(super) fn sys_sched_getattr(pid: u64, uattr: u64, size: u64, flags: u64) -> u64 {
    let size = size as usize;
    if uattr == 0
        || pid > PID_MAX
        || !(SIZE_VER0..=MAX_ATTR_SIZE).contains(&size)
        || flags as u32 != 0
    {
        return err(EINVAL);
    }
    let slot = match target(pid) {
        Ok(slot) => slot,
        Err(errno) => return errno,
    };
    let Some(state) = task::sched_read(slot) else {
        return err(ESRCH);
    };
    let written = size.min(SIZE_NOW);
    let mut raw = vec![0u8; written];
    raw[0..4].copy_from_slice(&(written as u32).to_le_bytes());
    raw[4..8].copy_from_slice(&u32::from(state.policy).to_le_bytes());
    let flags = if state.reset_on_fork {
        FLAG_RESET_ON_FORK
    } else {
        0
    };
    raw[8..16].copy_from_slice(&flags.to_le_bytes());
    raw[16..20].copy_from_slice(&i32::from(state.nice).to_le_bytes());
    match user_ptr::try_copy_to(uattr, &raw) {
        Ok(()) => 0,
        Err(_) => err(EFAULT),
    }
}
